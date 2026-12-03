/** A private, per-account rendezvous for discovering a bridge installation.
 * No credentials, conversation data or per-project paths are stored.
 */
import { randomUUID } from "node:crypto";
import {
  closeSync, constants, existsSync, fstatSync, lstatSync, openSync, readSync, readFileSync,
  renameSync, rmSync, writeFileSync,
} from "node:fs";
import { userInfo } from "node:os";
import { dirname, isAbsolute, join } from "node:path";
import { fileURLToPath } from "node:url";
import { assertWindowsPrivate, ensurePrivateDirectory, hostPlatform, windowsStateRoot } from "./platform.ts";
import { PROTOCOL_VERSION } from "./protocol.ts";

export const INSTALLATION_SCHEMA = 1;
const MAX_BYTES = 16 * 1024;

export interface Installation {
  schemaVersion: 1;
  protocolVersion: typeof PROTOCOL_VERSION;
  packageVersion: string;
  platform: ReturnType<typeof hostPlatform>;
  arch: string;
  node: string;
  cli: string;
  registry: string;
}

/** Independent of a POSIX launcher's XDG_STATE_HOME. */
export function installationPath(): string {
  const root = process.platform === "win32"
    ? windowsStateRoot()
    : join(userInfo().homedir, ".local", "state", "gentle-session-bridge");
  return join(root, "installation.json");
}

function validPath(value: unknown): value is string {
  return typeof value === "string" && isAbsolute(value)
    && value.length <= 4096 && !/[\x00-\x1f\x7f]/.test(value);
}

function validInstallation(value: unknown): value is Installation {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const r = value as Record<string, unknown>;
  return r.schemaVersion === INSTALLATION_SCHEMA && r.protocolVersion === PROTOCOL_VERSION
    && typeof r.packageVersion === "string" && /^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.+-]+)?$/.test(r.packageVersion)
    && r.platform === hostPlatform() && r.arch === process.arch
    && validPath(r.node) && validPath(r.cli) && validPath(r.registry);
}

function copy(value: Installation): Installation {
  const { schemaVersion, protocolVersion, packageVersion, platform, arch, node, cli, registry } = value;
  return { schemaVersion, protocolVersion, packageVersion, platform, arch, node, cli, registry };
}

export function describeInstallation(registry: string): Installation {
  const pkg = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8")) as { version?: unknown };
  const compiled = fileURLToPath(new URL("../dist/cli.js", import.meta.url));
  const cli = existsSync(compiled) ? compiled : fileURLToPath(new URL("./cli.ts", import.meta.url));
  const value = {
    schemaVersion: INSTALLATION_SCHEMA,
    protocolVersion: PROTOCOL_VERSION,
    packageVersion: pkg.version,
    platform: hostPlatform(),
    arch: process.arch,
    node: process.execPath,
    cli,
    registry,
  };
  if (!validInstallation(value) || !existsSync(cli)) throw new Error("Invalid bridge installation metadata or missing CLI");
  return value;
}

/** Called after a session starts, or explicitly by the CLI. */
export function writeInstallation(value: Installation, path = installationPath()): void {
  if (!validInstallation(value)) throw new Error("Invalid bridge installation metadata");
  if (!isAbsolute(path)) throw new Error("Installation locator path must be absolute");
  ensurePrivateDirectory(dirname(path));
  // Never follow a pre-existing symlink or replace a foreign-owned locator.
  try {
    const stat = lstatSync(path);
    if (!stat.isFile() || stat.isSymbolicLink()) throw new Error("Unsafe installation locator");
    if (process.platform === "win32") assertWindowsPrivate(path);
    else if (stat.uid !== process.getuid?.() || (stat.mode & 0o077) !== 0) throw new Error("Unsafe installation locator");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
  const temp = join(dirname(path), `.installation-${randomUUID()}.tmp`);
  const data = JSON.stringify(copy(value)) + "\n";
  if (Buffer.byteLength(data) > MAX_BYTES) throw new Error("Installation locator exceeds size limit");
  try {
    writeFileSync(temp, data, { flag: "wx", mode: 0o600 });
    renameSync(temp, path);
  } finally {
    rmSync(temp, { force: true });
  }
}

/** Missing locator is normal. Invalid or unsafe locators fail closed. */
export function readInstallation(path = installationPath()): Installation | null {
  if (!isAbsolute(path)) throw new Error("Installation locator path must be absolute");
  let fd: number | undefined;
  try {
    const dir = lstatSync(dirname(path));
    if (!dir.isDirectory() || dir.isSymbolicLink()) throw new Error("Unsafe installation locator directory");
    ensurePrivateDirectory(dirname(path));
    const entry = lstatSync(path);
    if (!entry.isFile() || entry.isSymbolicLink()) throw new Error("Unsafe installation locator");
    if (process.platform === "win32") assertWindowsPrivate(path);
    fd = openSync(path, process.platform === "win32" ? constants.O_RDONLY : constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
    const stat = fstatSync(fd);
    if (!stat.isFile() || stat.size > MAX_BYTES
      || (process.platform !== "win32" && (stat.uid !== process.getuid?.() || (stat.mode & 0o077) !== 0))) {
      throw new Error("Unsafe or oversized installation locator");
    }
    const buffer = Buffer.alloc(MAX_BYTES + 1);
    let total = 0;
    while (total < buffer.length) {
      const n = readSync(fd, buffer, total, buffer.length - total, null);
      if (!n) break;
      total += n;
    }
    if (total > MAX_BYTES) throw new Error("Installation locator exceeds size limit");
    const value: unknown = JSON.parse(buffer.subarray(0, total).toString("utf8"));
    if (!validInstallation(value)) throw new Error("Invalid or incompatible installation locator");
    return copy(value);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
    throw error;
  } finally {
    if (fd !== undefined) closeSync(fd);
  }
}

export function registerInstallation(registry: string): Installation {
  const installation = describeInstallation(registry);
  writeInstallation(installation);
  return installation;
}
