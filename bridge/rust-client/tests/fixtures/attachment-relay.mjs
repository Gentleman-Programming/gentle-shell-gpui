// Fake protocol-v1 relay used only by the desktop helper integration tests.
// It records no user data and never launches an actual agent.
import readline from "node:readline";
const [operation, id] = process.argv.slice(2);
if (operation !== "relay") process.exit(2);
const mode = process.env.GENTLE_TEST_RELAY_MODE ?? "normal";
let pings = 0;
const lines = readline.createInterface({ input: process.stdin });
for await (const line of lines) {
  const request = JSON.parse(line);
  if (request.type === "hello") {
    if (mode === "stall") continue;
    console.log(JSON.stringify({type:"hello_ok", version:1,
      instanceId: mode === "wrong" ? "00000000-0000-4000-8000-000000000099" : id}));
  } else if (request.type === "ping") {
    if (++pings > 1 && mode === "disconnect") process.exit(3);
    console.log(JSON.stringify({type:"pong", id:request.id}));
  } else {
    // Attach must never send a prompt, abort, or other RPC.
    process.exit(4);
  }
}
