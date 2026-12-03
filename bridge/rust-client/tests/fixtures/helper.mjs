import { createInterface } from "node:readline";
import { appendFileSync, readFileSync } from "node:fs";
const id = "12345678-1234-1234-1234-123456789abc";
const log = new URL("./requests.log", import.meta.url);
const [operation, instance] = process.argv.slice(2);
if (operation === "list") {
  console.log(JSON.stringify([{schemaVersion:1, protocolVersion:1, instanceId:id, pid:42,
    processIdentity:"fixture", sessionId:"test", cwd:"/test", model:null, status:"idle",
    startedAt:"2026-01-01T00:00:00Z",updatedAt:"2026-01-01T00:00:00Z",transport:"unix",processState:"running"}]));
} else if (operation === "relay" && instance === id) {
  const send = value => new Promise((resolve, reject) => process.stdout.write(JSON.stringify(value)+"\n", err => err ? reject(err) : resolve()));
  for await (const line of createInterface({input:process.stdin,crlfDelay:Infinity})) {
    const q=JSON.parse(line);
    appendFileSync(log, JSON.stringify(q)+"\n");
    if (q.type === "hello") await send({type:"hello_ok",version:1,instanceId:id});
    else if (q.type === "ping") await send({type:"pong",id:q.id});
    else if (q.type === "snapshot") {
      const requests = readFileSync(log,"utf8").split("\n").filter(Boolean).map(JSON.parse);
      const reset = requests.some(r => r.type === "subscribe" && r.after === 1);
      await send({type:"snapshot_ok",id:q.id,seq:reset?3:0,count:0,status:"idle"});
    } else if (q.type === "subscribe") {
      if (![0,1,3].includes(q.after)) throw new Error("unexpected cursor");
      await send({type:"subscribed",id:q.id,after:q.after});
      if (q.after === 0) {
        await send({type:"event",instanceId:id,seq:1,kind:"agent.start",data:{status:"working"}});
        process.exit(0);
      }
      if (q.after === 1) {
        await send({type:"event",instanceId:id,seq:2,kind:"agent.end",data:{status:"idle"}});
        await send({type:"event",instanceId:id,seq:3,kind:"history.reset",data:{}});
      }
      if (q.after === 3) await send({type:"event",instanceId:id,seq:4,kind:"agent.start",data:{status:"working"}});
    } else if (q.type === "send_prompt") {
      // Simulate a lost receipt after dispatch; the client must never resend.
      process.exit(0);
    } else throw new Error("unexpected request");
  }
} else process.exitCode = 2;
