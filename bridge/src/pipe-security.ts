import { randomBytes } from "node:crypto";
import { lstatSync, readFileSync, writeFileSync, rmSync } from "node:fs";
import { join } from "node:path";
import { createServer, connect, type Server, type TLSSocket } from "node:tls";
import { assertWindowsPrivate, ensurePrivateDirectory, windowsStateRoot } from "./platform.ts";

const INSTANCE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
// Only PSK suites are enabled: no unauthenticated or certificate fallback.
const cipher = "PSK-AES256-GCM-SHA384";
function credentialPath(id: string): string {
  if (!INSTANCE.test(id)) throw new Error("Invalid instance ID");
  const root = windowsStateRoot();
  ensurePrivateDirectory(root);
  const directory = join(root, "credentials");
  ensurePrivateDirectory(directory);
  return join(directory, id + ".key");
}
export function createPipeKey(id: string): Buffer {
  const path = credentialPath(id);
  const key = randomBytes(32);
  writeFileSync(path, key, { flag: "wx", mode: 0o600 });
  try { assertWindowsPrivate(path); } catch (error) { rmSync(path, { force: true }); throw error; }
  return key;
}
export function readPipeKey(id: string): Buffer {
  const path = credentialPath(id);
  assertWindowsPrivate(path);
  const stat = lstatSync(path);
  if (!stat.isFile() || stat.size !== 32) throw new Error("Invalid pipe credential");
  return readFileSync(path);
}
export function removePipeKey(id: string): void { rmSync(credentialPath(id), { force: true }); }
export function securePipeServer(id: string, key: Buffer, onConnection: (socket: TLSSocket) => void): Server {
  return createServer({ minVersion: "TLSv1.2", maxVersion: "TLSv1.2", ciphers: cipher, handshakeTimeout: 5000,
    pskCallback: (_socket, identity) => identity === id ? key : null }, socket => {
      if (socket.getCipher().name !== cipher) { socket.destroy(); return; }
      onConnection(socket);
    });
}
export function securePipeConnect(path: string, id: string, key: Buffer): TLSSocket {
  // No X.509 certificate is used. Authentication is via a high-entropy per-runtime PSK,
  // and the explicit cipher whitelist prevents certificate or plaintext fallback.
  return connect({ path, minVersion: "TLSv1.2", maxVersion: "TLSv1.2", ciphers: cipher,
    pskCallback: () => ({ identity: id, psk: key }), checkServerIdentity: () => undefined });
}
