import assert from "node:assert/strict";
import {test} from "node:test";
import {mkdtemp,writeFile,readFile,rm} from "node:fs/promises";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {targetArgs,treeRows,SessionManagement} from "../src/session-management.ts";
import type {ExtensionAPI,ExtensionContext,ExtensionCommandContext} from "@earendil-works/pi-coding-agent";
test("targets are scoped to the current session and reject paths and unknown keys",()=>{
  assert.deepEqual(targetArgs('{"sessionId":"s","target":"entry"}',"session_fork","s"),{sessionId:"s",target:"entry"});
  for(const raw of ['{"sessionId":"old","target":"e"}','{"sessionId":"s","target":"../x"}','{"sessionId":"s","target":"e","extra":true}'])assert.throws(()=>targetArgs(raw,"session_resume","s"));
  assert.throws(()=>targetArgs('{"sessionId":"s","target":"e"}',"session_close","s"));
});
test("tree reports branches and fork eligibility without recursion",()=>{
  const entries=[{id:"a",parentId:null,type:"message",message:{role:"user",content:"A"}},{id:"b",parentId:"a",type:"message",message:{role:"assistant",content:"B"}},{id:"c",parentId:"a",type:"message",message:{role:"user",content:"C"}}];
  const tree=treeRows(entries,"c",0);
  assert.deepEqual(tree.rows.map(r=>[r.id,r.depth,r.active,r.leaf,r.forkable]),[["a",0,true,false,true],["b",1,false,false,false],["c",1,true,true,true]]);
});
test("lifecycle dispatch uses an unguessable one-use ticket and owner context",async()=>{
  let dispatched="";let calls=0;
  const pi={getCommands:()=>[{name:"gentle-session-bridge",source:"extension"}],sendUserMessage:(s:string)=>{dispatched=s;}};
  const ctx={cwd:process.cwd(),isIdle:()=>true,hasPendingMessages:()=>false,isProjectTrusted:()=>true,sessionManager:{getSessionId:()=>"s"},newSession:async()=>{calls++;return {cancelled:false}}};
  const manager=new SessionManagement(pi as unknown as ExtensionAPI,()=>ctx as unknown as ExtensionContext,()=>true,()=>new Set());
  try {
    await manager.perform("session_new",'{"sessionId":"s"}');
    assert.equal(await manager.dispatch("wrong",ctx as unknown as ExtensionCommandContext),false);
    assert.equal(manager.pending,true);
    await new Promise(r=>setTimeout(r,180));
    assert.match(dispatched,/^\/gentle-session-bridge dispatch-/);
    const token=dispatched.split("dispatch-")[1]!;
    assert.equal(await manager.dispatch(token,ctx as unknown as ExtensionCommandContext),true);
    assert.equal(await manager.dispatch(token,ctx as unknown as ExtensionCommandContext),false);
    assert.equal(calls,1);assert.equal(manager.latest?.status,"completed");
  }finally{manager.dispose();}
});
test("disabled controller cancels queued operations before dispatch",async()=>{
  let enabled=true;let sent=0;
  const pi={getCommands:()=>[{name:"gentle-session-bridge",source:"extension"}],sendUserMessage:()=>{sent++;}};
  const ctx={isIdle:()=>true,hasPendingMessages:()=>false,sessionManager:{getSessionId:()=>"s"}};
  const manager=new SessionManagement(pi as unknown as ExtensionAPI,()=>ctx as unknown as ExtensionContext,()=>enabled,()=>new Set());
  try {await manager.perform("session_new",'{"sessionId":"s"}');enabled=false;await new Promise(r=>setTimeout(r,180));assert.equal(sent,0);assert.equal(manager.latest?.status,"cancelled");}finally{manager.dispose();}
});

test("session history exposes only page metadata and blocks already active sessions",async()=>{
  const files=Array.from({length:45},(_,i)=>({id:"saved-"+i,path:"/private/session-"+i+".jsonl",cwd:"/project",modified:new Date("2026-01-01"),messageCount:1,firstMessage:"Hello"}));
  const pi={getCommands:()=>[{name:"gentle-session-bridge",source:"extension"}],sendUserMessage:()=>{}};
  const ctx={cwd:"/project",sessionManager:{getSessionId:()=>"s",getSessionDir:()=>"/private"}};
  const manager=new SessionManagement(pi as unknown as ExtensionAPI,()=>ctx as unknown as ExtensionContext,()=>true,()=>new Set(["saved-41"]),async()=>files);
  try {
    const result=await manager.read("session_history",'{"offset":40}') as {rows:{id:string;active:boolean}[];total:number};
    assert.equal(result.total,45);assert.equal(result.rows.length,5);assert.equal(result.rows[1]?.active,true);
    assert.ok(!JSON.stringify(result).includes("/private"));
    await assert.rejects(manager.perform("session_resume",'{"sessionId":"s","target":"saved-41"}'),/already active/);
  }finally{manager.dispose();}
});
test("tree pagination and active branches remain consistent",()=>{
  const entries=Array.from({length:45},(_,i)=>({id:"e"+i,parentId:i===0?null:"e"+(i-1),type:"message",message:{role:"user",content:"x"}}));
  const result=treeRows(entries,"e44",40);
  assert.equal(result.total,45);assert.equal(result.rows.length,5);assert.equal(result.rows[0]?.depth,40);assert.equal(result.rows[4]?.leaf,true);
});

test("resume, fork, navigate and close use the original command context",async()=>{
  const root=await mkdtemp(join(tmpdir(),"bridge-sessions-"));
  const file=join(root,"saved.jsonl"); await writeFile(file,"{}");
  const calls:unknown[]=[]; let command="";
  const pi={getCommands:()=>[{name:"gentle-session-bridge",source:"extension"}],sendUserMessage:(s:string)=>{command=s}};
  const ctx={cwd:root,isIdle:()=>true,hasPendingMessages:()=>false,isProjectTrusted:()=>true,
    sessionManager:{getSessionId:()=>"s",getSessionDir:()=>root,getEntries:()=>[{id:"e",type:"message",message:{role:"user"}}]},
    switchSession:async(path:string)=>{calls.push(["resume",path]);return {cancelled:false}},
    fork:async(id:string,opts:unknown)=>{calls.push(["fork",id,opts]);return {cancelled:false}},
    navigateTree:async(id:string,opts:unknown)=>{calls.push(["tree",id,opts]);return {cancelled:true}},
    shutdown:()=>{calls.push(["close"]);}};
  const manager=new SessionManagement(pi as unknown as ExtensionAPI,()=>ctx as unknown as ExtensionContext,()=>true,()=>new Set(),
    async()=>[{id:"saved",path:file,cwd:root,modified:new Date(),messageCount:1,firstMessage:"saved"}]);
  try {
    for(const [action,args,status] of [
      ["session_resume",{sessionId:"s",target:"saved"},"completed"],
      ["session_fork",{sessionId:"s",target:"e",position:"at"},"completed"],
      ["session_navigate",{sessionId:"s",target:"e",summarize:true},"cancelled"],
      ["session_close",{sessionId:"s"},"completed"],
    ] as const) {
      command="";await manager.perform(action,JSON.stringify(args));
      await new Promise(r=>setTimeout(r,180));
      assert.ok(command.startsWith("/gentle-session-bridge dispatch-"));
      assert.equal(await manager.dispatch(command.split("dispatch-")[1]!,ctx as unknown as ExtensionCommandContext),true);
      assert.equal(manager.latest?.status,status);
    }
    assert.deepEqual(calls,[["resume",file],["fork","e",{position:"at"}],["tree","e",{summarize:true}],["close"]]);
  }finally{manager.dispose();await rm(root,{recursive:true,force:true});}
});
test("Markdown export uses a new project file and omits hidden reasoning and raw images",async()=>{
  const root=await mkdtemp(join(tmpdir(),"bridge-export-"));
  const ctx={cwd:root,isIdle:()=>true,hasPendingMessages:()=>false,isProjectTrusted:()=>true,sessionManager:{
    getSessionId:()=>"s",getBranch:()=>[{type:"message",message:{role:"user",content:"Question"}},
      {type:"message",message:{role:"assistant",content:[{type:"thinking",thinking:"private"},{type:"image",data:"base64"},{type:"text",text:"Answer"}]}}]}};
  const manager=new SessionManagement({} as ExtensionAPI,()=>ctx as unknown as ExtensionContext,()=>true,()=>new Set());
  try {
    const result=await manager.perform("session_export",'{"sessionId":"s"}') as {file:string;format:string};
    assert.equal(result.format,"markdown");assert.match(result.file,/^gentle-session-[a-f0-9-]+\.md$/);
    const text=await readFile(join(root,result.file),"utf8");
    assert.match(text,/Question/);assert.match(text,/Answer/);assert.match(text,/\[Image attachment\]/);assert.doesNotMatch(text,/private|base64/);
  }finally{manager.dispose();await rm(root,{recursive:true,force:true});}
});
