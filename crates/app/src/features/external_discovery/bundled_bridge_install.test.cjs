// Isolated Unix installer and package-inspection fixture. No real account
// configuration is modified. Node 24's version check is simulated explicitly.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const vm = require("node:vm");
const { createHash } = require("node:crypto");
const { spawnSync } = require("node:child_process");
const { test } = require("node:test");
const script = fs.readFileSync(path.join(__dirname, "bundled_bridge_install.cjs"), "utf8");
const digest = value => createHash("sha256").update(value).digest("hex");
const revision = "0b3adf17f60e38d40832c4d203ae5d24afedf793";
const unix = { skip: process.platform === "win32" };

function makeBundle(rev = revision) {
  return {
    revision: rev,
    files: Object.entries({
      "package.json": JSON.stringify({ name: "gentle-session-bridge", version: "0.1.0", pi: { extensions: ["./src/index.ts"] } }),
      "src/index.ts": "// test only\n",
      "src/cli.ts": "// cli test only\n",
    }).map(([path, contents]) => ({ path, contents, sha256: digest(contents) })),
  };
}
function fixture(t) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "bundled-bridge-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const agent = path.join(home, ".gentle-shell", "agent");
  fs.mkdirSync(agent, { recursive: true, mode: 0o700 });
  const target = path.join(agent, "extensions", "gentle-session-bridge");
  const install = bundle => {
    const p = { versions: { node: "24.0.0" }, getuid: process.getuid, env: {}, exitCode: 0 };
    try {
      vm.runInNewContext(script, {
        require: n => n === "node:os" ? { userInfo: () => ({ homedir: home }) } : require(n),
        bundle, process: p, Buffer, console: { log() {} },
      });
      return 0;
    } catch { return p.exitCode || 1; }
  };
  const probe = () => {
    const result = spawnSync("sh", [path.join(__dirname, "bridge_probe.sh"), ""], { env: { ...process.env, HOME: home }, encoding: "utf8" });
    assert.equal(result.status, 0, result.stderr);
    return result.stdout.split("\n").slice(0, 4);
  };
  return { home, agent, target, install, probe };
}
test("fresh install and managed probe", unix, t => {
  const f = fixture(t);
  assert.equal(f.install(makeBundle()), 0);
  assert.deepEqual(f.probe(), [revision, "https://github.com/javijec/gentle-session-bridge.git", "1", "1"]);
});
test("managed update retains backup and rejects changed file", unix, t => {
  const f = fixture(t);
  assert.equal(f.install(makeBundle()), 0);
  const newer = "a".repeat(40);
  assert.equal(f.install(makeBundle(newer)), 0);
  assert.equal(f.probe()[0], newer);
  assert.equal(fs.readdirSync(f.agent).filter(x => x.startsWith(".bridge-backup-")).length, 1);
  fs.appendFileSync(path.join(f.target, "src", "cli.ts"), "changed");
  assert.equal(f.probe()[2], "0");
  assert.equal(f.install(makeBundle()), 23);
  assert.match(fs.readFileSync(path.join(f.target, "src", "cli.ts"), "utf8"), /changed/);
});
test("reject path traversal and corrupt hash", unix, t => {
  const f = fixture(t);
  const b = makeBundle();
  b.files.push({ path: "../escape", contents: "x", sha256: digest("x") });
  assert.equal(f.install(b), 24);
  const c = makeBundle();
  c.files[0].sha256 = "a".repeat(64);
  assert.equal(f.install(c), 24);
  assert.equal(fs.existsSync(f.target), false);
});
test("refuse existing custom registration and ambiguous agent layouts", unix, t => {
  const f = fixture(t);
  fs.writeFileSync(path.join(f.agent, "settings.json"), JSON.stringify({ packages: ["git:github.com/javijec/gentle-session-bridge"] }));
  assert.equal(f.install(makeBundle()), 23);
  fs.unlinkSync(path.join(f.agent, "settings.json"));
  fs.mkdirSync(path.join(f.home, ".local/share/gentle-shell/agent"), { recursive: true });
  assert.equal(f.install(makeBundle()), 21);
});
