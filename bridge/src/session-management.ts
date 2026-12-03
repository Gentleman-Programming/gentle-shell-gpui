import type { ExtensionAPI, ExtensionContext, ExtensionCommandContext } from "@earendil-works/pi-coding-agent";
import { randomUUID } from "node:crypto";
import { realpath, lstat, writeFile } from "node:fs/promises";
import { join, dirname } from "node:path";
import { isObject } from "./protocol.ts";

export const SESSION_READS = ["session_history", "session_tree"] as const;
export const SESSION_WRITES = ["session_new", "session_resume", "session_fork", "session_navigate", "session_close", "session_export"] as const;
export type SessionAction = typeof SESSION_READS[number] | typeof SESSION_WRITES[number];
export type LifecycleAction = Exclude<SessionAction, "session_history" | "session_tree" | "session_export">;
export const SESSION_COMMAND = "gentle-session-bridge";
const PAGE_SIZE = 40;
const MAX_EXPORT_BYTES = 8 * 1024 * 1024;
type Operation = {action:LifecycleAction; status:"accepted"|"running"|"completed"|"cancelled"|"failed"; message?:string};
type Target = {sessionId:string; target?:string; position?:"before"|"at"; summarize?:boolean};
type SessionRow = {id:string; name:string; modified:string; messageCount:number; active:boolean; current:boolean};
type SessionFile = {id:string; path:string; cwd:string; name?:string; modified:Date; messageCount:number; firstMessage:string};
type Entry = {id:string;parentId:string|null;type:string;timestamp?:string;message?:unknown};
type Ticket = {token:string;action:LifecycleAction;args:Target;path?:string;timer?:ReturnType<typeof setTimeout>;expires?:ReturnType<typeof setTimeout>};

function clip(value:unknown, length:number):string {
  return typeof value==="string" ? value.slice(0,length).replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/g,"") : "";
}
function identifier(value:unknown):value is string {
  return typeof value==="string" && /^[A-Za-z0-9](?:[A-Za-z0-9._-]{0,254}[A-Za-z0-9])?$/.test(value);
}
function parseObject(raw:string|undefined):Record<string,unknown> {
  let v:unknown;
  try { v=JSON.parse(raw??"{}"); } catch { throw Error("Invalid session request"); }
  if (!isObject(v)) throw Error("Invalid session request");
  return v;
}
export function targetArgs(raw:string|undefined, action:SessionAction, sessionId:string):Target {
  const v=parseObject(raw);
  if (v.sessionId!==sessionId || !identifier(v.sessionId)) throw Error("Session changed; refresh first");
  const needsTarget=["session_resume","session_fork","session_navigate"].includes(action);
  if (needsTarget ? !identifier(v.target) : v.target!==undefined) throw Error("Invalid session request");
  const allowed=["sessionId",...(needsTarget?["target"]:[]),...(action==="session_fork"?["position"]:[]),...(action==="session_navigate"?["summarize"]:[])];
  if (Object.keys(v).some(k=>!allowed.includes(k)) ||
      (v.position!==undefined && v.position!=="before" && v.position!=="at") ||
      (v.summarize!==undefined && typeof v.summarize!=="boolean")) throw Error("Invalid session request");
  return {sessionId, ...(typeof v.target==="string"?{target:v.target}:{}),
    ...(v.position==="before"||v.position==="at"?{position:v.position}:{}),
    ...(typeof v.summarize==="boolean"?{summarize:v.summarize}:{})};
}
function page(raw:string|undefined):number {
  const v=parseObject(raw);
  if (Object.keys(v).some(k=>k!=="offset") || (v.offset!==undefined && (!Number.isSafeInteger(v.offset)||Number(v.offset)<0||Number(v.offset)>100000))) throw Error("Invalid session request");
  return Number(v.offset??0);
}
function messageText(message:unknown, limit:number):string {
  if (!isObject(message)) return "";
  if (typeof message.content==="string") return clip(message.content,limit);
  if (!Array.isArray(message.content)) return "";
  let out="";
  for (const p of message.content) {
    if (!isObject(p)) continue;
    const text=p.type==="text"?clip(p.text,limit):p.type==="image"?"[Image attachment]":"";
    if (text) out+=(out?"\n":"")+text;
    if (out.length>=limit) break;
  }
  return out.slice(0,limit);
}
export function treeRows(entries:readonly Entry[], leaf:string|null, offset:number) {
  const byId=new Map(entries.map(e=>[e.id,e]));
  const depths=new Map<string,number>();
  const active=new Set<string>();
  for(let at=leaf;at && !active.has(at);at=byId.get(at)?.parentId??null) active.add(at);
  // Entries are normally chronological with parents first. No recursive walk of untrusted graphs.
  for(const e of entries) depths.set(e.id,e.parentId?Math.min(50,(depths.get(e.parentId)??0)+1):0);
  const rows=entries.slice(offset,offset+PAGE_SIZE).map(e=>({id:e.id,parentId:e.parentId,depth:depths.get(e.id)??0,type:e.type,
    role:isObject(e.message)?clip(e.message.role,40):"",preview:messageText(e.message,220),
    active:active.has(e.id),leaf:e.id===leaf,forkable:e.type==="message"&&isObject(e.message)&&e.message.role==="user"}));
  return {rows,offset,total:entries.length,leaf};
}
export class SessionManagement {
  private ticket?:Ticket;
  private closed=false;
  private operation?:Operation;
  private readonly pi:Pick<ExtensionAPI,"getCommands"|"sendUserMessage">;
  private readonly context:()=>ExtensionContext;
  private readonly admitted:()=>boolean;
  private readonly activeSessions:()=>Set<string>;
  private readonly discover?:()=>Promise<SessionFile[]>;
  constructor(pi:Pick<ExtensionAPI,"getCommands"|"sendUserMessage">,
    context:()=>ExtensionContext, admitted:()=>boolean,
    activeSessions:()=>Set<string>, discover?:()=>Promise<SessionFile[]>) {
    this.pi=pi; this.context=context; this.admitted=admitted;
    this.activeSessions=activeSessions; this.discover=discover;
  }
  get pending():boolean { return !!this.ticket; }
  get latest():Operation|undefined { return this.operation; }
  get capabilities() {
    const ctx=this.context();
    const manager=ctx.sessionManager;
    const command=typeof this.pi.getCommands==="function" && typeof this.pi.sendUserMessage==="function" &&
      this.pi.getCommands().filter(c=>c.name===SESSION_COMMAND&&c.source==="extension").length===1;
    return {history:typeof manager.getSessionDir==="function",tree:typeof manager.getEntries==="function"&&typeof manager.getLeafId==="function",
      lifecycle:command,export:typeof manager.getBranch==="function",close:command};
  }
  private available():boolean { return !this.closed&&this.admitted(); }
  private async files():Promise<SessionFile[]> {
    if (this.discover) return this.discover();
    const ctx=this.context();
    const {SessionManager}=await import("@earendil-works/pi-coding-agent");
    return SessionManager.list(ctx.cwd,ctx.sessionManager.getSessionDir(),undefined,AbortSignal.timeout(20000));
  }
  async read(action:"session_history"|"session_tree",raw?:string):Promise<unknown> {
    if (!this.available()) throw Error("External control disabled");
    const ctx=this.context(), offset=page(raw);
    const current=ctx.sessionManager.getSessionId();
    if (action==="session_tree") {
      if(!this.capabilities.tree) throw Error("Session operation unavailable");
      return {sessionId:current,...treeRows(ctx.sessionManager.getEntries(),ctx.sessionManager.getLeafId(),offset)};
    }
    if(!this.capabilities.history) throw Error("Session operation unavailable");
    const files=await this.files();
    if(!this.available()||this.context().sessionManager.getSessionId()!==current) throw Error("Session changed; refresh first");
    const active=this.activeSessions();
    const eligible=files.filter(f=>identifier(f.id));
    const rows:SessionRow[]=eligible.slice(offset,offset+PAGE_SIZE).map(f=>({id:f.id,name:clip(f.name,160)||clip(f.firstMessage,160)||"Untitled session",
      modified:f.modified.toISOString(),messageCount:f.messageCount,active:active.has(f.id),current:f.id===current}));
    return {sessionId:current,rows,offset,total:eligible.length};
  }
  async perform(action:Exclude<SessionAction,typeof SESSION_READS[number]>,raw?:string):Promise<unknown> {
    if (!this.available()||this.pending) throw Error("Session operation unavailable");
    const ctx=this.context();
    const args=targetArgs(raw,action,ctx.sessionManager.getSessionId());
    if(action==="session_export") {
      if(!this.capabilities.export) throw Error("Session operation unavailable");
      const lines=["# Gentle Shell conversation","","Session: "+args.sessionId,""];
      let size=Buffer.byteLength(lines.join("\n"));
      for(const entry of ctx.sessionManager.getBranch()){
        if(entry.type!=="message") continue;
        const msg=entry.message;
        if(!isObject(msg)||!["user","assistant","toolResult","custom"].includes(String(msg.role))) continue;
        const body=messageText(msg,MAX_EXPORT_BYTES+1);
        const line="## "+String(msg.role)+"\n\n"+body+"\n";
        size+=Buffer.byteLength(line);
        if(size>MAX_EXPORT_BYTES) throw Error("Conversation export exceeds size limit");
        lines.push(line);
      }
      const root=await realpath(ctx.cwd);
      if(!this.available()||!ctx.isIdle()||ctx.hasPendingMessages()||!ctx.isProjectTrusted()||this.context().sessionManager.getSessionId()!==args.sessionId) throw Error("Session changed; refresh first");
      const name="gentle-session-"+randomUUID()+".md";
      await writeFile(join(root,name),lines.join("\n"),{flag:"wx",mode:0o600});
      return {accepted:true,file:name,format:"markdown"};
    }
    if(!this.capabilities.lifecycle) throw Error("Session operation unavailable");
    let path:string|undefined;
    if(action==="session_resume"){
      if(args.target===args.sessionId || this.activeSessions().has(args.target!)) throw Error("Session already active");
      const files=await this.files();
      const file=files.find(f=>f.id===args.target);
      if(!file) throw Error("Session not found");
      const dir=await realpath(ctx.sessionManager.getSessionDir());
      if(!file.path.endsWith(".jsonl")||!(await lstat(file.path)).isFile()) throw Error("Session not found");
      path=await realpath(file.path);
      if(dirname(path)!==dir) throw Error("Session not found");
    }
    if(action==="session_fork"||action==="session_navigate"){
      const entry=ctx.sessionManager.getEntries().find(e=>e.id===args.target);
      if(!entry||(action==="session_fork"&&(entry.type!=="message"||entry.message.role!=="user"))) throw Error("Session entry not found");
    }
    if(!this.available()||this.pending||!ctx.isIdle()||ctx.hasPendingMessages()||this.context().sessionManager.getSessionId()!==args.sessionId) throw Error("Session changed; refresh first");
    if(action==="session_resume"&&this.activeSessions().has(args.target!)) throw Error("Session already active");
    const ticket:Ticket={token:randomUUID(),action,args,path};
    this.ticket=ticket;
    this.operation={action,status:"accepted"};
    // Return admission before invoking an operation which may retire the socket.
    // A lost receipt is ambiguous: callers must rediscover, never retry automatically.
    ticket.timer=setTimeout(()=>{
      if(this.ticket!==ticket||!this.available()||!this.context().isIdle()||this.context().hasPendingMessages()){this.finish(ticket,"cancelled");return;}
      if(!this.capabilities.lifecycle){this.finish(ticket,"failed","Session command unavailable");return;}
      ticket.expires=setTimeout(()=>{if(this.operation?.status==="accepted")this.finish(ticket,"failed","Session command was not dispatched");},15000);
      ticket.expires.unref();
      try {this.pi.sendUserMessage("/"+SESSION_COMMAND+" dispatch-"+ticket.token,{expandPromptTemplates:true});}
      catch {this.finish(ticket,"failed","Session command was not dispatched");}
    },100);
    ticket.timer.unref();
    return {accepted:true,pending:true,action};
  }
  async dispatch(token:string,ctx:ExtensionCommandContext):Promise<boolean>{
    const ticket=this.ticket;
    if(!ticket||token!==ticket.token||this.operation?.status!=="accepted") return false;
    if(ticket.expires)clearTimeout(ticket.expires);
    this.operation={action:ticket.action,status:"running"};
    try {
      if(!this.available()||!ctx.isIdle()||ctx.hasPendingMessages()||ctx.sessionManager.getSessionId()!==ticket.args.sessionId||
          this.context().sessionManager.getSessionId()!==ticket.args.sessionId||!ctx.isProjectTrusted()) {
        this.finish(ticket,"cancelled");return true;
      }
      const {action,args}=ticket;
      if(action==="session_resume"&&this.activeSessions().has(args.target!)){this.finish(ticket,"cancelled","Session already active");return true;}
      if(action==="session_resume"){
        if(!ticket.path||!(await lstat(ticket.path)).isFile()||await realpath(ticket.path)!==ticket.path||
            dirname(ticket.path)!==await realpath(ctx.sessionManager.getSessionDir())){this.finish(ticket,"cancelled","Session not found");return true;}
      }
      // Recheck after filesystem awaits before asking the owner to change sessions.
      if(!this.available()||!ctx.isIdle()||ctx.hasPendingMessages()||!ctx.isProjectTrusted()||ctx.sessionManager.getSessionId()!==args.sessionId||(action==="session_resume"&&this.activeSessions().has(args.target!))){this.finish(ticket,"cancelled");return true;}
      if(action==="session_close"){ctx.shutdown();this.finish(ticket,"completed");return true;}
      const result=action==="session_new"?await ctx.newSession()
        :action==="session_resume"?await ctx.switchSession(ticket.path!)
        :action==="session_fork"?await ctx.fork(args.target!,{position:args.position??"before"})
        :await ctx.navigateTree(args.target!,{summarize:args.summarize??false});
      this.finish(ticket,result.cancelled?"cancelled":"completed");
    }catch{this.finish(ticket,"failed","Operation failed or was refused by the original host");}
    return true;
  }
  private finish(ticket:Ticket,status:Operation["status"],message?:string){
    if(this.ticket!==ticket)return;
    if(ticket.timer)clearTimeout(ticket.timer);
    if(ticket.expires)clearTimeout(ticket.expires);
    this.ticket=undefined;
    this.operation={action:ticket.action,status,...(message?{message}:{})};
  }
  dispose(){this.closed=true;if(this.ticket)this.finish(this.ticket,"cancelled");}
}
