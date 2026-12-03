import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { liveSmoke } from "./live-smoke.ts";
import { SshBridge } from "../src/ssh.ts";

const root = fileURLToPath(new URL("../", import.meta.url));
const usage = `Usage: npm run validate -- [--install] [--audit] [--live [INSTANCE_ID]] [--prompt] [--ssh HOST REMOTE_CLI]
  No flags: typecheck, all tests, npm pack dry-run (no real agent required).
  --install: run npm install first.
  --audit: also run npm audit (reports vulnerabilities; never fixes them).
  --live: verify an existing idle Gentle Shell session; select automatically only if exactly one is not suspended.
  --ssh: run --live over SSH using an absolute remote CLI path.\n  --prompt: additionally send one test prompt (requires --live with an explicit instance ID and TUI opt-in).
`;

async function main(): Promise<void> {
  const args = process.argv.slice(2);
  if (args.includes("--help") || args.includes("-h")) { console.log(usage); return; }
  let install = false, audit = false, live = false, prompt = false;
  let id: string | undefined;
  let ssh: SshBridge | undefined;
  const seen = new Set<string>();
  for (let i = 0; i < args.length; i++) {
    const arg = args[i]!;
    if (seen.has(arg)) throw new Error(`Duplicate option: ${arg}`);
    seen.add(arg);
    if (arg === "--install") install = true;
    else if (arg === "--audit") audit = true;
    else if (arg === "--prompt") prompt = true;
    else if (arg === "--ssh") {
      const host = args[++i], remoteCli = args[++i];
      if (!host || !remoteCli) throw new Error("--ssh requires HOST and REMOTE_CLI");
      ssh = new SshBridge({ host, remoteCli, remoteNode: process.env.GENTLE_BRIDGE_REMOTE_NODE, remotePlatform: /^[A-Za-z]:[\\\\/]/.test(remoteCli) ? "win32" : "unix" });
    } else if (arg === "--live") {
      live = true;
      const next = args[i + 1];
      if (next && !next.startsWith("-")) { id = next; i++; }
    } else throw new Error(`Unknown option: ${arg}\n${usage}`);
  }
  if (ssh && !live) throw new Error("--ssh requires --live");
  if (prompt && (!live || !id)) throw new Error("--prompt requires --live INSTANCE_ID; no automatic selection for write tests");
  const platform = process.platform;
  if (!["linux", "win32", "darwin"].includes(platform)) throw new Error("Validation supports Linux, Windows and macOS clients");
  // npm is a .cmd shim on Windows; invoke npm's actual JS entrypoint with Node.
  const npmCli = process.env.npm_execpath;
  if (!npmCli && platform === "win32") throw new Error("Run through npm run validate on Windows");
  if (Number(process.versions.node.split(".")[0]) < 24) throw new Error("Node.js 24 or newer is required");
  console.log(`Gentle Session Bridge validation | ${platform} | Node ${process.version}`);
  if (platform !== "linux") console.log("NOTE: Linux-specific host tests skip on this platform; portable host and client tests still run");
  const passed: string[] = [];
  const run = (name: string, argv: string[]): void => {
    console.log(`\n==> ${name}`);
    const result = npmCli
      ? spawnSync(process.execPath, [npmCli, ...argv], { cwd: root, stdio: "inherit" })
      : spawnSync("npm", argv, { cwd: root, stdio: "inherit" });
    if (result.error) throw result.error;
    if (result.status !== 0) throw new Error(`${name} failed (${result.signal ?? result.status ?? "unknown status"})`);
    passed.push(name);
    console.log(`PASS: ${name}`);
  };
  if (install) run("Dependency installation", ["install"]);
  run("Typecheck", ["run", "typecheck"]);
  run("Unit and integration tests", ["test"]);
  run("Build distributable CLI", ["run", "build"]);
  run("Package dry-run", ["pack", "--dry-run"]);
  if (audit) run("Dependency audit", ["audit"]);
  if (live) {
    console.log("\n==> Real host smoke test");
    await liveSmoke(id, prompt, ssh ? { list: () => ssh.list(), connect: id => ssh.connect(id) } : undefined);
    passed.push("Real host smoke test");
  }
  console.log(`\nPASS: ${passed.join(" | ")}`);
  if (!live) console.log("SKIP: real host checks (use --live)");
  if (live && !prompt) console.log("SKIP: real prompt submission (use --live INSTANCE_ID --prompt)");
  console.log("Manual host UI rendering, permission dialogs and real abort behavior are not certified by this script.");
}

try { await main(); }
catch (error) {
  console.error(`\nFAIL: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
}
