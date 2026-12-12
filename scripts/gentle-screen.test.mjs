// The `screen` tool's template (crates/app/src/features/screen/gentle-screen.ts)
// as an agent in WSL runs it: the app writes a Windows path into it, and the
// tool must run that `.exe` and read its screenshots through `/mnt/<drive>`.
// Run with `node --test scripts/gentle-screen.test.mjs`; needs no Pi and no app.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import { test } from "node:test";

const template = readFileSync(
	new URL("../crates/app/src/features/screen/gentle-screen.ts", import.meta.url),
	"utf8",
);

/** The tool as the app writes it for `exe`, on `platform`, with fake processes and files. */
function load(exe, platform, { answer = "", error = null, stderr = "" } = {}) {
	const calls = { exec: [], read: [], rm: [] };
	const source = stripTypeScriptTypes(template.replace("__GENTLE_APP__", JSON.stringify(exe)))
		.replace(/^import .*$/gm, "")
		.replace("export default function", "return function");
	const execFile = (file, args, _options, done) => {
		calls.exec.push({ file, args });
		done(error, answer, stderr);
	};
	const fs = {
		readFile: async (path) => (calls.read.push(path), Buffer.from("png")),
		rm: async (path) => void calls.rm.push(path),
	};
	const Type = new Proxy({}, { get: () => () => ({}) });
	const register = new Function("execFile", "fs", "process", "Type", "StringEnum", source)(
		execFile,
		fs,
		{ platform },
		Type,
		() => ({}),
	);
	let tool;
	register({ registerTool: (t) => (tool = t) });
	return { tool, calls };
}

const winApp = String.raw`C:\Users\Ana Li\AppData\Local\Programs\Gentle Shell\gentle-shell-gpui.exe`;
const wslApp = "/mnt/c/Users/Ana Li/AppData/Local/Programs/Gentle Shell/gentle-shell-gpui.exe";

test("an agent in WSL runs the app's Windows executable through /mnt", async () => {
	const { tool, calls } = load(winApp, "linux", { answer: '{"ok":{"windows":[]}}' });
	const result = await tool.execute("1", { op: "windows" });
	assert.equal(calls.exec[0].file, wslApp);
	assert.deepEqual(calls.exec[0].args, ["--screen", "--json", '{"op":"windows"}']);
	assert.equal(result.content[0].text, '{\n "windows": []\n}');
});

test("an agent in WSL reads and removes a screenshot the app wrote on Windows", async () => {
	const shot = String.raw`C:\Users\MLOPEZ~1\AppData\Local\Temp\gentle-screen-1-2.png`;
	const answer = JSON.stringify({ ok: { path: shot, width: 800, height: 600 } });
	const { tool, calls } = load(winApp, "linux", { answer });
	const result = await tool.execute("1", { op: "screenshot", window: 7 });
	const here = "/mnt/c/Users/MLOPEZ~1/AppData/Local/Temp/gentle-screen-1-2.png";
	assert.deepEqual(calls.read, [here]);
	assert.deepEqual(calls.rm, [here]);
	assert.equal(result.content[1].type, "image");
});

test("verbatim and forward-slash Windows paths map too; other drives keep their letter", async () => {
	for (const [exe, expected] of [
		[String.raw`\\?\D:\Tools\gentle-shell-gpui.exe`, "/mnt/d/Tools/gentle-shell-gpui.exe"],
		["E:/apps/gentle-shell-gpui.exe", "/mnt/e/apps/gentle-shell-gpui.exe"],
	]) {
		const { tool, calls } = load(exe, "linux", { answer: '{"ok":{}}' });
		await tool.execute("1", { op: "windows" });
		assert.equal(calls.exec[0].file, expected);
	}
});

test("paths stay as they are where the app and the agent share a system", async () => {
	for (const [exe, platform] of [
		[winApp, "win32"],
		["/opt/gentle-shell/gentle-shell-gpui", "linux"],
		["/Applications/Gentle Shell.app/Contents/MacOS/gentle-shell-gpui", "darwin"],
	]) {
		const { tool, calls } = load(exe, platform, { answer: '{"ok":{}}' });
		await tool.execute("1", { op: "windows" });
		assert.equal(calls.exec[0].file, exe);
	}
});

test("an app it can't start is reported plainly, not as a bare ENOENT", async () => {
	const error = Object.assign(new Error(`spawn ${wslApp} ENOENT`), { code: "ENOENT" });
	const { tool } = load(winApp, "linux", { error });
	await assert.rejects(tool.execute("1", { op: "windows" }), {
		message: `gentle-screen can't run the Gentle Shell app at ${wslApp} (an agent in WSL needs Windows interop on to run it)`,
	});
	const native = load("/opt/gentle-shell/gentle-shell-gpui", "linux", {
		error: Object.assign(new Error("spawn ENOENT"), { code: "ENOENT" }),
	});
	await assert.rejects(native.tool.execute("1", { op: "windows" }), {
		message: "gentle-screen can't run the Gentle Shell app at /opt/gentle-shell/gentle-shell-gpui",
	});
});

test("the app's own error text still reaches the agent", async () => {
	const { tool } = load(winApp, "linux", { error: new Error("exit 1"), stderr: "gentle-screen: no window 7\n" });
	await assert.rejects(tool.execute("1", { op: "windows" }), { message: "gentle-screen: no window 7" });
});
