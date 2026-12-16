// Gentle Shell GPUI: the `screen` tool. Agents launch desktop apps, look at
// their windows and use them, through `gentle-screen` (the app's command);
// screenshots reach the agent without a grant. Input reaches apps this tool
// launched; any other app needs the user's desktop-control grant. Written by
// the app; edits here are overwritten.
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { StringEnum } from "@earendil-works/pi-ai";
import { Type } from "typebox";
import { execFile } from "node:child_process";
import { promises as fs } from "node:fs";

// The app's executable, filled in when the app writes this file.
const APP = here(__GENTLE_APP__);

/**
 * A path the app gave (its executable, a screenshot it wrote) as this agent
 * reads it. An agent in WSL runs Linux while the app runs on Windows: there
 * `C:\…` is `/mnt/c/…`, and Windows interop runs the app's `.exe`.
 */
function here(path: string): string {
	const windows = process.platform === "linux" && /^(?:\\\\\?\\)?([A-Za-z]):[\\/](.*)$/.exec(path);
	return windows ? `/mnt/${windows[1].toLowerCase()}/${windows[2].replace(/\\/g, "/")}` : path;
}

/** Why the app couldn't run, said so the agent knows what to fix. */
function failure(error: (Error & { code?: unknown }) | null, stderr: string, tool: string): Error {
	if (error?.code === "ENOENT") {
		return new Error(
			`${tool} can't run the Gentle Shell app at ${APP}` +
				(APP.startsWith("/mnt/") ? " (an agent in WSL needs Windows interop on to run it)" : ""),
		);
	}
	return new Error(stderr.trim() || error?.message || `${tool} gave no answer`);
}

const OPS = ["launch", "windows", "screenshot", "click", "type", "key", "scroll", "quit"];

type Json = Record<string, unknown>;

/** Runs one operation; its `{ok}` or `{error}` answer. */
function run(op: Json, signal?: AbortSignal): Promise<Json> {
	const { promise, resolve, reject } = Promise.withResolvers<Json>();
	execFile(APP, ["--screen", "--json", JSON.stringify(op)], { signal, maxBuffer: 8 << 20 }, (error, stdout, stderr) => {
		const text = stdout.trim();
		if (text) {
			try {
				return resolve(JSON.parse(text) as Json);
			} catch {}
		}
		reject(failure(error, stderr, "gentle-screen"));
	});
	return promise;
}

export default function gentleScreen(pi: ExtensionAPI) {
	pi.registerTool({
		name: "screen",
		label: "Screen",
		description:
			"Launch a desktop app, look at its windows and use it, to check what you built. " +
			"launch {command: [program, ...args], app?, cwd?, wait?} starts it and answers its first window (app names the app when the command hands off, e.g. ['open', '-a', 'Calculator'] with app 'Calculator'). " +
			"windows {app?, pid?} lists windows (frontmost first). screenshot {window | app | pid} shows you a window (or the whole screen with none). " +
			"click {window, x, y, button?, count?}, type {window, text}, key {window, keys: 'enter', 'cmd+s', 'ctrl+shift+tab'}, scroll {window, dy, x?, y?}: x and y are pixels of that window's screenshot. " +
			"click and scroll with screen: true instead of a window act at a point of the whole-screen screenshot (the taskbar, the desktop, an icon), for the user's apps. " +
			"quit {pid} stops an app you launched. Input reaches apps you launched (and their children) as before. " +
			"On macOS input to an app you launched reaches it in the background when it can (a control pressed or a text field focused through Accessibility, keys without cmd sent to the app, a scroll bar moved): the user's pointer and front app stay. Otherwise (cmd shortcuts, right or double clicks, a canvas or editor, no scroll bar) it brings the app to the front and moves the pointer. " +
			"Each input answer says which: mode 'background' or 'foreground' (always foreground for other apps and screen: true). foreground: true always takes the front path. " +
			"Any other app needs desktop control: Gentle Shell asks the user for a 30-minute grant before the first input and again after Stop, expiry or restart. It asks them to confirm detected risky input (pressing Send, Pay or Delete, Return in a message box, the Delete key, or a click or Return on something it can't read), and never reaches password managers, system settings or Gentle Shell itself. Don't touch the user's apps unless the task needs them. The error kind says why input failed: not_allowed (desktop control is off and the user didn't turn it on, or Gentle Shell couldn't be reached), declined (the user said no, or didn't answer before the request expired; the message says which; either way don't retry it without asking them), blocked (never reachable), covered (another window is in front; take a screenshot and try again), stopped (the user ended control; ask before going on), changed (the target moved, or what the input would press now shows a risk not confirmed in this request; take a screenshot and try again), failed (the system refused the input, or the target's app couldn't be brought to the front). blocked comes before any input and sends nothing. not_allowed and declined send nothing when they answer the grant asked before the first input; when they answer a confirmation asked partway through a type or key (a risky piece or chord after earlier ones, such as Delete after Tab in keys 'tab delete'), the input before it was already sent. covered, stopped, changed and failed can also come after part of the input went: some characters of a type, some chords of a key, some notches of a scroll, or some presses of a multiple click (count 2 or more; its message says so and sent counts the presses already sent); failed comes that way too when the app can't be brought back to the front after a confirmation partway through. After any error but blocked, take a screenshot and check what arrived before retrying, so a retry doesn't repeat input (and still never retry a declined one without asking the user). With a window, input fails (failed) if its app can't be brought to the front; with screen: true it goes only while the point's window belongs to the app that was allowed (covered otherwise). A click or scroll under desktop control goes only when the window at that point belongs to the allowed app (otherwise covered), and a scroll moves at most 10000 pixels per command. Take a screenshot after each step to check it.",
		parameters: Type.Object({
			op: StringEnum(OPS, { description: "What to do" }),
			command: Type.Optional(Type.Array(Type.String(), { description: "launch: the program and its arguments" })),
			app: Type.Optional(Type.String({ description: "An app's name (part of it)" })),
			cwd: Type.Optional(Type.String()),
			wait: Type.Optional(Type.Number({ description: "launch: seconds to wait for a window (20)" })),
			pid: Type.Optional(Type.Number()),
			window: Type.Optional(Type.Number({ description: "A window id from windows or launch" })),
			screen: Type.Optional(Type.Boolean({ description: "click, scroll: true for a point of the whole screen, without a window" })),
			x: Type.Optional(Type.Number()),
			y: Type.Optional(Type.Number()),
			button: Type.Optional(StringEnum(["left", "right", "middle"])),
			count: Type.Optional(Type.Number({ description: "click: 2 for a double click" })),
			text: Type.Optional(Type.String()),
			keys: Type.Optional(Type.String()),
			dy: Type.Optional(Type.Number({ description: "scroll: pixels, positive is down" })),
			foreground: Type.Optional(
				Type.Boolean({ description: "click, type, key, scroll: bring the app to the front (moves the pointer) instead of trying the background first" }),
			),
		}),
		async execute(_id, p, signal) {
			const answer = await run({ ...p }, signal);
			if (answer.error) throw new Error(JSON.stringify(answer.error));
			const ok = (answer.ok ?? {}) as Json;
			if (p.op === "screenshot" && typeof ok.path === "string") {
				const file = here(ok.path);
				const data = (await fs.readFile(file)).toString("base64");
				await fs.rm(file, { force: true });
				const what = ok.window ? `window ${ok.window}` : "the screen";
				return {
					content: [
						{ type: "text", text: `Screenshot of ${what} (${ok.width}×${ok.height}; click in these pixels)` },
						{ type: "image", data, mimeType: "image/png" },
					],
					details: undefined,
				};
			}
			return { content: [{ type: "text", text: JSON.stringify(ok, null, 1) }], details: undefined };
		},
	});
}
