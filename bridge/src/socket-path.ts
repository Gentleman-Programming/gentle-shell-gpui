import { chmodSync, lstatSync, mkdirSync, unlinkSync } from "node:fs";
import { join } from "node:path";

const INSTANCE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function socketPath(instanceId: string): string {
  if (!INSTANCE.test(instanceId)) throw new Error("Invalid instance ID");
  if (process.platform === "win32") return `\\\\.\\pipe\\gentle-session-bridge-${instanceId}`;
  if (!["linux", "darwin"].includes(process.platform) || !process.getuid) throw new Error("Unsupported IPC platform");
  const uid = process.getuid();
  // Short, fixed base avoids Linux's 108-byte sockaddr_un limit.
  const directory = join("/tmp", `gentle-session-bridge-${uid}`);
  mkdirSync(directory, { mode: 0o700, recursive: true });
  const stat = lstatSync(directory);
  if (!stat.isDirectory() || stat.uid !== uid || (stat.mode & 0o777) !== 0o700) {
    throw new Error("Unsafe socket directory: expected a private 0700 directory owned by the current user");
  }
  const path = join(directory, `${instanceId}.sock`);
  if (Buffer.byteLength(path) > (process.platform === "darwin" ? 103 : 107)) throw new Error("Unix socket path too long");
  return path;
}

export function secureSocket(path: string): void {
  const stat = lstatSync(path);
  if (!stat.isSocket() || stat.uid !== process.getuid?.()) throw new Error("Unsafe socket");
  chmodSync(path, 0o600);
}

export function verifySocket(path: string): void {
  const stat = lstatSync(path);
  if (!stat.isSocket() || stat.uid !== process.getuid?.() || (stat.mode & 0o777) !== 0o600) {
    throw new Error("Unsafe socket: expected a 0600 Unix socket owned by the current user");
  }
}

/** Only called after the registry proves the owning runtime is gone. */
export function removeStaleSocket(instanceId: string): void {
  const path = socketPath(instanceId);
  try {
    verifySocket(path);
    unlinkSync(path);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
}
