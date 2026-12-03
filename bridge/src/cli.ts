import { createInterface } from "node:readline";
import { randomUUID } from "node:crypto";
import { chat } from "./chat.ts";
import { isRequestId } from "./protocol.ts";
import { SessionRegistry, defaultRegistryPath } from "./registry.ts";
import { readInstallation, registerInstallation, describeInstallation } from "./installation.ts";
import { IpcClient } from "./ipc-client.ts";
import { SshBridge } from "./ssh.ts";
import { relay, relayTransport } from "./relay.ts";
import { localDiagnostics } from "./diagnostics.ts";
import { watchSession, type Connector } from "./watch.ts";
import { desktopList, desktopAttach } from "./desktop.ts";
import { desktopWatch } from "./desktop-watch.ts";
import { desktopPrompt } from "./desktop-prompt.ts";
import { desktopAdvanced } from "./desktop-advanced.ts";

async function watch(connect: Connector, instanceId: string, resume: number | undefined, remote: boolean): Promise<void> {
  await watchSession(connect, instanceId, resume, {
    snapshot: async snapshot => {
      const line = JSON.stringify({ type: "snapshot", instanceId, ...snapshot }) + "\n";
      await new Promise<void>((resolve, reject) => process.stdout.write(line, error => error ? reject(error) : resolve()));
    },
    event: event => {
      if (process.stdout.writableLength > 1024 * 1024) throw new Error("Output reader too slow; resume from the last consumed sequence");
      process.stdout.write(JSON.stringify(event) + "\n");
    },
    retry: (_error, attempt) => console.error(`SSH stream disconnected; reconnect attempt ${attempt}`),
  }, { retries: remote ? 5 : 0 });
}

async function main(): Promise<void> {
  let args = process.argv.slice(2);
  let ssh: SshBridge | undefined;
  if (args[0] === "remote") {
    const [, host, remoteCli, ...rest] = args;
    if (!host || !remoteCli || rest.length === 0) throw new Error("Usage: bridge remote HOST /absolute/path/src/cli.ts COMMAND [ARGS]");
    ssh = new SshBridge({ host, remoteCli, remoteNode: process.env.GENTLE_BRIDGE_REMOTE_NODE, remotePlatform: /^[A-Za-z]:[\\\\/]/.test(remoteCli) ? "win32" : "unix" });
    args = rest;
  }
  const [command, instanceId, ...extra] = args;
  if (!ssh && command === "desktop-list" && !instanceId && extra.length === 0) {
    desktopList();
    return;
  }
  if (!ssh && command === "desktop-advanced" && instanceId && extra.length === 0) {
    await desktopAdvanced(instanceId); return;
  }
  if (!ssh && command === "desktop-abort" && instanceId && extra.length === 0) {
    await desktopPrompt(instanceId, true);
    return;
  }
  if (!ssh && command === "desktop-prompt" && instanceId && extra.length === 0) {
    await desktopPrompt(instanceId);
    return;
  }
  if (!ssh && command === "desktop-watch-live" && instanceId && extra.length === 0) {
    await desktopWatch(instanceId, true);
    return;
  }
  if (!ssh && command === "desktop-watch" && instanceId && extra.length === 0) {
    await desktopWatch(instanceId);
    return;
  }
  if (!ssh && command === "desktop-attach" && instanceId && extra.length === 0) {
    await desktopAttach(instanceId);
    return;
  }
  if (!ssh && !instanceId && extra.length === 0) {
    if (command === "register") {
      console.log(JSON.stringify(registerInstallation(defaultRegistryPath())));
      return;
    }
    if (command === "locate") {
      console.log(JSON.stringify(readInstallation()));
      return;
    }
    if (command === "version" || command === "--version") {
      const { packageVersion, protocolVersion, schemaVersion } = describeInstallation(defaultRegistryPath());
      console.log(JSON.stringify({ packageVersion, protocolVersion, schemaVersion }));
      return;
    }
  }
  if (command === "diagnose" && !ssh && !instanceId && extra.length === 0) {
    console.log(JSON.stringify(localDiagnostics(), null, 2));
    return;
  }
  if (command === "relay" && instanceId && extra.length === 0) {
    if (ssh) await relayTransport(ssh.openRelay(instanceId));
    else await relay(instanceId);
    return;
  }
  const list = () => ssh ? ssh.list() : Promise.resolve(new SessionRegistry().list());
  const connect: Connector = id => ssh ? ssh.connect(id) : IpcClient.connect(id);
  if (command === "list" && !instanceId && extra.length === 0) {
    process.stdout.write(JSON.stringify(await list(), null, 2) + "\n");
    return;
  }
  const resume = command === "watch" && extra.length === 2 && extra[0] === "--after" && /^\d+$/.test(extra[1] ?? "") ? Number(extra[1]) : undefined;
  const requestId = command === "send" && extra.length === 3 && extra[1] === "--id" ? extra[2]
    : command === "abort" && extra.length === 2 && extra[0] === "--id" ? extra[1] : undefined;
  const valid = command === "send" ? (extra.length === 1 || (extra.length === 3 && isRequestId(requestId)))
    : command === "abort" ? (extra.length === 0 || (extra.length === 2 && isRequestId(requestId)))
    : command === "watch" ? (extra.length === 0 || (resume !== undefined && Number.isSafeInteger(resume)))
    : extra.length === 0;
  if (!command || !["ping", "connect", "history", "watch", "send", "abort", "chat"].includes(command) || !instanceId || !valid) {
    console.error("Usage: node --experimental-strip-types src/cli.ts list | register | locate | version | diagnose | ping <instance-id> | connect <instance-id> | history <instance-id> | watch <instance-id> [--after SEQ] | send <instance-id> <text> [--id ID] | abort <instance-id> [--id ID] | chat <instance-id>");
    process.exitCode = 2;
    return;
  }
  const record = (await list()).find((entry) => entry.instanceId === instanceId);
  if (!record || !record.transport) throw new Error("No active session with that instance ID");
  if (record.processState === "suspended") throw new Error(`Session ${instanceId} is suspended (PID ${record.pid}); resume it before connecting`);
  if (command === "watch") { await watch(connect, instanceId, resume, !!ssh); return; }
  if (command === "chat") { await chat(instanceId, connect); return; }
  const client = await connect(instanceId);
  try {
    if (command === "ping") {
      const id = await client.ping();
      console.log(JSON.stringify({ type: "pong", id, instanceId }));
      return;
    }
    if (command === "send" || command === "abort") {
      const id = requestId ?? randomUUID();
      try {
        const receipt = command === "send" ? await client.sendPrompt(extra[0] ?? "", id) : await client.abort(id);
        console.log(JSON.stringify(receipt));
        if (!receipt.ok) process.exitCode = 1;
      } catch (error) {
        console.error(`Request ${id}: outcome unconfirmed; inspect the transcript before retrying with the same ID.`);
        throw error;
      }
      return;
    }
    if (command === "history") {
      console.log(JSON.stringify(await client.history(), null, 2));
      return;
    }
    console.log(`Connected to ${instanceId}; enter ping or quit`);
    const input = createInterface({ input: process.stdin, terminal: false });
    client.onClose(() => input.close());
    try {
      for await (const line of input) {
        const action = line.trim();
        if (action === "quit") break;
        if (action === "ping") console.log(JSON.stringify({ type: "pong", id: await client.ping(), instanceId }));
        else if (action) console.error("Commands: ping, quit");
      }
    } finally { input.close(); }
  } finally { client.close(); }
}

try { await main(); }
catch (error) {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
}
