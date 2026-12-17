// Run with `node --test scripts/*.test.mjs`, without Pi or a running Desktop app.
import assert from "node:assert/strict";
import { stripTypeScriptTypes } from "node:module";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const template = readFileSync(new URL("../crates/app/src/features/browser/gentle-browser.ts", import.meta.url), "utf8");
const winApp = String.raw`C:\Program Files\Gentle Shell\gentle-shell-gpui.exe`;
const app = "/mnt/c/Program Files/Gentle Shell/gentle-shell-gpui.exe";
const winPng = String.raw`D:\Temp Folder\gentle-browser-1.png`;
const png = "/mnt/d/Temp Folder/gentle-browser-1.png";
const tabs = { op: "tabs" };
const screenshot = { op: "screenshot", tab: "demo" };
const tabsResult = { content: [{ type: "text", text: "tabs" }], details: undefined };
const pngBytes = Buffer.from("89504e470d0a1a0a", "hex");

function browser({ platform = "linux", env = { WSL_DISTRO_NAME: "Debian" }, release = "", executable = winApp,
  image = winPng, localApp = app, localImage = png, conversion = {}, onConversion, readError } = {}) {
  const calls = [];
  let tool;
  const notFound = new Error("ENOENT");
  const execFile = (file, args, options, callback) => {
    calls.push([file, args, options]);
    if (file === "wslpath") {
      const [error, output] = conversion[args[1]] ?? [null, `${args[1] === executable ? localApp : localImage}\r\n`];
      queueMicrotask(() => {
        onConversion?.();
        callback(options.signal?.aborted ? options.signal.reason : error, output, "");
      });
    } else if (file !== localApp) {
      callback(notFound, "", "");
    } else {
      const ok = JSON.parse(args[2]).op === "screenshot" ? { path: image, width: 1, height: 2 } : "tabs";
      callback(null, JSON.stringify({ ok }), "");
    }
  };
  const fs = {
    async readFile(path) {
      calls.push(["read", path]);
      if (path !== localImage) throw notFound;
      if (readError) throw readError;
      return pngBytes;
    },
    async rm(path, options) { calls.push(["rm", path, options]); },
  };
  const js = stripTypeScriptTypes(template.replace("__GENTLE_APP__", JSON.stringify(executable)), { mode: "strip" });
  const dependencies = new Map([
    ["@earendil-works/pi-ai", { StringEnum: () => {} }],
    ["typebox", { Type: { Object: () => {}, Optional: () => {}, String: () => {}, Boolean: () => {}, Number: () => {} } }],
    ["node:child_process", { execFile }],
    ["node:fs", { promises: fs }],
    ["node:os", { release: () => release }],
  ]);
  const source = js.replace(/^import (\{[^\n]+\}) from "([^"]+)";$/gm,
    (_, names, module) => `const ${names.replace(/\bas\b/g, ":")} = dependencies.get(${JSON.stringify(module)});`)
    .replace("export default function", "return function");
  new Function("dependencies", "process", source)(dependencies, { platform, env })({ registerTool(value) { tool = value; } });
  return { calls, execute: (params, signal) => tool.execute("id", params, signal) };
}

const translate = (path, signal) => ["wslpath", ["-u", path], { signal }];
const launch = (path, op, signal) => [path, ["--browser", "--json", JSON.stringify(op)], { signal, maxBuffer: 32 << 20 }];

for (const environment of [{}, { env: { WSL_INTEROP: "/run/WSL/1_interop" } }, { env: {}, release: "6.18.58.1-microsoft-standard-WSL2" }]) {
  test(`WSL resolves the Desktop path without changing argv (${Object.keys(environment.env ?? { WSL_DISTRO_NAME: true })[0] ?? "kernel"})`, async () => {
    const { calls, execute } = browser(environment);
    const { signal } = new AbortController();
    assert.deepEqual(await execute(tabs, signal), tabsResult);
    assert.deepEqual(calls, [translate(winApp, signal), launch(app, tabs, signal)]);
  });
}

test("WSL reads and removes only the resolved screenshot path", async () => {
  const { calls, execute } = browser({ executable: app });
  const { signal } = new AbortController();
  assert.deepEqual(await execute(screenshot, signal), {
    content: [{ type: "text", text: "Screenshot of demo (1×2)" },
      { type: "image", data: "iVBORw0KGgo=", mimeType: "image/png" }],
    details: undefined,
  });
  assert.deepEqual(calls, [launch(app, screenshot, signal), translate(winPng, signal), ["read", png], ["rm", png, { force: true }]]);
});

for (const platform of ["win32", "darwin", "linux", "WSL"]) {
  test(`${platform} leaves native paths untouched`, async () => {
    const executable = platform === "win32" ? winApp : app;
    const image = platform === "win32" ? winPng : png;
    const env = platform === "linux" ? {} : { WSL_DISTRO_NAME: "Debian" };
    const { calls, execute } = browser({ platform: platform === "WSL" ? "linux" : platform, env,
      executable, image, localApp: executable, localImage: image });
    assert.equal((await execute(screenshot)).content[1].data, "iVBORw0KGgo=");
    assert.deepEqual(calls, [launch(executable, screenshot), ["read", image], ["rm", image, { force: true }]]);
  });
}

const missing = new Error("spawn wslpath ENOENT");
for (const [boundary, path] of [["launch", winApp], ["screenshot", winPng]]) {
  for (const [label, result, expected] of [
    ["conversion failure", [missing, ""], missing],
    ["non-absolute conversion output", [null, "relative/path\n"], /wslpath/],
    ["empty conversion output", [null, "\n"], /wslpath/],
  ]) {
    test(`${label} stops ${boundary} before the path is used`, async () => {
      const { calls, execute } = browser({ executable: boundary === "launch" ? winApp : app, conversion: { [path]: result } });
      await assert.rejects(execute(boundary === "launch" ? tabs : screenshot), expected);
      assert.deepEqual(calls, [...(boundary === "screenshot" ? [launch(app, screenshot)] : []), translate(path)]);
    });
  }
  test(`cancellation during ${boundary} conversion prevents use of the converted path`, async () => {
    const controller = new AbortController();
    const { signal } = controller;
    const cancellation = new Error("cancelled");
    const { calls, execute } = browser({ executable: boundary === "launch" ? winApp : app,
      onConversion: () => controller.abort(cancellation) });
    await assert.rejects(execute(boundary === "launch" ? tabs : screenshot, signal), cancellation);
    assert.deepEqual(calls, [...(boundary === "screenshot" ? [launch(app, screenshot, signal)] : []), translate(path, signal)]);
  });
}

test("a failed screenshot read does not remove the file", async () => {
  const readError = new Error("read failed");
  const { calls, execute } = browser({ executable: app, readError });
  await assert.rejects(execute(screenshot), readError);
  assert.deepEqual(calls, [launch(app, screenshot), translate(winPng), ["read", png]]);
});
