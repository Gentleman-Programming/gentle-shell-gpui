import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtempSync, rmSync, mkdirSync, writeFileSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { randomBytes } from "node:crypto";
import { execFileSync } from "node:child_process";
import { once } from "node:events";
import { createConnection, type Socket } from "node:net";
import { securePipeServer, securePipeConnect } from "../src/pipe-security.ts";
import { socketPath } from "../src/socket-path.ts";
import { SessionRegistry } from "../src/registry.ts";
import { createSessionLifecycle } from "../src/session.ts";
import { localTransport, assertWindowsPrivate } from "../src/platform.ts";
import { IpcServer } from "../src/ipc-server.ts";
import { IpcClient } from "../src/ipc-client.ts";
import { SessionControl } from "../src/control.ts";
import { Transcript } from "../src/transcript.ts";
import { sshArgs } from "../src/ssh.ts";

test("host publishes and accepts an authenticated local client on the native transport", { timeout: 90000 }, async t => {
  const root = mkdtempSync(join(tmpdir(), "gsb-portable-"));
  const previousStateRoot = process.env.GENTLE_BRIDGE_WINDOWS_STATE_ROOT;
  if (process.platform === "win32") process.env.GENTLE_BRIDGE_WINDOWS_STATE_ROOT = join(root, "bridge-state");
  let server: IpcServer | undefined;
  t.after(async () => {
    try { await server?.close(); }
    finally {
      if (previousStateRoot === undefined) delete process.env.GENTLE_BRIDGE_WINDOWS_STATE_ROOT;
      else process.env.GENTLE_BRIDGE_WINDOWS_STATE_ROOT = previousStateRoot;
      rmSync(root, { recursive: true, force: true });
    }
  });
  const registry = process.platform === "win32" ? new SessionRegistry() : new SessionRegistry(join(root, "sessions"));
  const life = createSessionLifecycle();
  const transcript = new Transcript(life.instanceId);
  let sent = 0;
  const control = new SessionControl({ isIdle: () => true, hasPendingMessages: () => false,
    sendPrompt: text => { sent++; transcript.message("end", { role: "user", content: text, timestamp: 1 }); }, abort: () => {} });
  control.setEnabled(true);
  server = await IpcServer.start(life.instanceId, undefined, transcript, control);
  registry.publish(life, { sessionId: "portable-host", cwd: process.cwd(), model: null, status: "idle", transport: localTransport() });
  assert.equal(registry.list()[0]?.transport, localTransport());
  const client = await IpcClient.connect(life.instanceId);
  try {
    await client.ping();
    const receipt = await client.sendPrompt("Prueba ñ 🚀", "portable");
    assert.equal(receipt.code, "dispatched");
    assert.deepEqual(await client.sendPrompt("Prueba ñ 🚀", "portable"), receipt);
    assert.equal(sent, 1);
    assert.equal((await client.history()).rows.length, 1);
  } finally { client.close(); }
  await server.close();
  registry.remove(life.instanceId);
  assert.deepEqual(registry.list(), []);
});

test("Windows SSH command uses encoded PowerShell and native argument paths", () => {
  const args = sshArgs({ host: "win", remoteCli: "C:\\Users\\a b\\src\\cli.ts", remotePlatform: "win32" }, "list");
  const command = args.at(-1)!;
  assert.match(command, /^powershell\.exe .* -EncodedCommand /);
  const decoded = Buffer.from(command.split(" ").at(-1)!, "base64").toString("utf16le");
  assert.ok(decoded.includes('C:\\Users\\a b\\src\\cli.ts'));
  assert.ok(decoded.includes("UseShellExecute=$false"));
});

test("PSK IPC authenticates both sides and rejects wrong keys and plaintext", { timeout: 15000 }, async t => {
  const id = createSessionLifecycle().instanceId;
  const path = socketPath(id);
  const key = randomBytes(32);
  let accepted = 0;
  const server = securePipeServer(id, key, socket => {
    accepted++;
    socket.end("authenticated");
  });
  server.on("tlsClientError", (_error, socket) => socket.destroy());
  const sockets: Socket[] = [];
  t.after(async () => {
    for (const socket of sockets) socket.destroy();
    await new Promise<void>(resolve => server.close(() => resolve()));
  });
  server.listen(path);
  await once(server, "listening");
  const wrong = securePipeConnect(path, id, randomBytes(32));
  sockets.push(wrong);
  await once(wrong, "error");
  assert.equal(accepted, 0);
  const plain = createConnection(path);
  plain.on("error", () => {});
  const closed = new Promise<void>(resolve => plain.once("close", () => resolve()));
  sockets.push(plain);
  plain.write("plaintext hello not allowed\n");
  await closed;
  assert.equal(accepted, 0);
  const good = securePipeConnect(path, id, key);
  sockets.push(good);
  const received = once(good, "data");
  await once(good, "secureConnect");
  assert.equal(good.authorized, true);
  const [data] = await received;
  assert.equal(String(data), "authenticated");
  assert.equal(accepted, 1);
});

test("Windows ACL checks work without PowerShell module autoload and reject inherited directories", { skip: process.platform !== "win32", timeout: 30000 }, t => {
  const root = mkdtempSync(join(tmpdir(), "gsb-acl-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const privateDir = join(root, "private");
  assertWindowsPrivate(privateDir, true);
  const file = join(privateDir, "test.key");
  writeFileSync(file, "fixture", { flag: "wx" });
  assertWindowsPrivate(file);
  const inherited = join(privateDir, "inherited");
  mkdirSync(inherited);
  assert.throws(() => assertWindowsPrivate(inherited, true), /Directory ACL must not inherit/);
  assert.throws(() => assertWindowsPrivate(file, true), /Expected a directory/);
  assert.equal(readFileSync(file, "utf8"), "fixture", "Existing file must not be replaced or modified");
  assertWindowsPrivate(privateDir, true); // Existing private directories remain valid.
});

test("Windows host and CLI resolve the same registered profile despite launcher environment redirection", { skip: process.platform !== "win32", timeout: 45000 }, t => {
  const root = mkdtempSync(join(tmpdir(), "gsb-known-folder-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const moduleUrl = new URL("../src/platform.ts", import.meta.url).href;
  const code = "import { windowsStateRoot } from " + JSON.stringify(moduleUrl) + "; console.log(windowsStateRoot());";
  const env = { ...process.env };
  delete env.GENTLE_BRIDGE_WINDOWS_STATE_ROOT;
  const resolve = (environment: NodeJS.ProcessEnv) => execFileSync(process.execPath,
    ["--experimental-strip-types", "--input-type=module", "-e", code],
    { env: environment, encoding: "utf8", timeout: 15000, windowsHide: true }).trim();
  const canonical = resolve(env);
  const redirected = join(root, "gentle-shell", "install", "state");
  mkdirSync(redirected, { recursive: true });
  const isolated = { ...env, LOCALAPPDATA: redirected, USERPROFILE: redirected, HOME: redirected, APPDATA: join(redirected, "Roaming") };
  assert.equal(resolve(isolated), canonical);
  assert.equal(resolve({ ...isolated, LOCALAPPDATA: join(redirected, "missing") }), canonical);
  assert.notEqual(canonical, join(redirected, "gentle-session-bridge"));
  assert.equal(resolve({ ...isolated, GENTLE_BRIDGE_WINDOWS_STATE_ROOT: root }), root);
});
