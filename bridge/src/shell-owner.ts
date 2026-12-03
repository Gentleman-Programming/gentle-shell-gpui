// Bridge to the existing Gentle Shell owners, not the desktop RPC router.
// Every request is scoped to the originating live ExtensionContext.
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import type { Action, AdvancedHost } from "./advanced.ts";
import { isObject } from "./protocol.ts";
import { parsePlanLimits } from "./remote-ui.ts";
import { pendingShellQuestion, replyShellQuestion } from "./shell-questions.ts";

export function safeRead<T>(read: () => T, fallback: T): T {
  try { return read(); } catch { return fallback; }
}
function number(v: unknown): number | undefined {
  return typeof v === "number" && Number.isFinite(v) && v >= 0 ? v : undefined;
}
function count(v: unknown): number | undefined {
  const n = number(v);
  return n === undefined ? undefined : Math.min(Number.MAX_SAFE_INTEGER, Math.floor(n));
}
function text(v: unknown, max = 256): string { return typeof v === "string" ? v.slice(0, max) : ""; }
export function normalizedContext(value: unknown): ReturnType<AdvancedHost["state"]>["context"] {
  if (!isObject(value)) return null;
  const tokens = count(value.tokens), contextWindow = count(value.contextWindow ?? value.window);
  const percent = number(value.percent) ?? (tokens !== undefined && contextWindow ? 100 * tokens / contextWindow : undefined);
  if (tokens === undefined && contextWindow === undefined && percent === undefined) return null;
  return { tokens: tokens ?? null, ...(contextWindow !== undefined ? {contextWindow} : {}), percent: percent === undefined ? null : Math.min(100, percent) };
}

type Service = { schema: string; dispose(): void; read?(): unknown; apply?(request: unknown): Promise<unknown>; clear?(): Promise<unknown>; refresh?(provider?: string): Promise<unknown> };
type Owner = "session" | "profiles" | "usage";
function discover(pi: ExtensionAPI, context: ExtensionContext, owner: Owner): Promise<Service | undefined> {
  return new Promise(resolve => {
    let settled = false;
    const finish = (service?: Service) => {
      if (settled) { if (service) safeRead(() => service.dispose(), undefined); return; }
      settled = true; clearTimeout(timer); resolve(service);
    };
    const timer = setTimeout(() => finish(), 150);
    try {
      pi.events?.emit("gentle:desktop:" + owner + "-service", { context, respond(value: unknown) {
        if (!isObject(value) || value.schema !== "gentle-pi.desktop-" + owner + "-service/v1" || typeof value.dispose !== "function") return;
        const method = owner === "profiles" ? value.apply : value.read;
        if (typeof method !== "function") return;
        finish(value as unknown as Service);
      }});
    } catch { finish(); }
  });
}
async function snapshot(pi: ExtensionAPI, ctx: ExtensionContext): Promise<Record<string, unknown> | undefined> {
  const service = await discover(pi, ctx, "session");
  if (!service) return undefined;
  try { const value = service.read?.(); return isObject(value) ? value : undefined; }
  catch { return undefined; }
  finally { safeRead(() => service.dispose(), undefined); }
}
function reportedLimits(value: unknown) {
  if (!isObject(value)) return [];
  const providers = Array.isArray(value.providers) && value.providers.length ? value.providers : [value];
  return parsePlanLimits(providers.flatMap(provider => {
    if (!isObject(provider) || typeof provider.provider !== "string" || !Array.isArray(provider.limits)) return [];
    return provider.limits.flatMap(limit => {
      if (!isObject(limit) || !Array.isArray(limit.windows)) return [];
      return limit.windows.flatMap(window => {
        if (!isObject(window)) return [];
        const reset = number(window.resetAt), fetched = number(provider.fetchedAt);
        return [{provider: provider.provider, label: text(window.label) || text(limit.name), percent: window.usedPercent,
          plan: provider.plan, status: provider.status, windowSeconds: window.windowSeconds,
          ...(fetched === undefined ? {} : {fetchedAt: fetched < 1e12 ? fetched * 1000 : fetched}),
          ...(reset === undefined ? {} : {resetAt: reset < 1e12 ? reset * 1000 : reset})}];
      });
    });
  }));
}
export async function shellDetails(pi: ExtensionAPI, ctx: ExtensionContext): Promise<Partial<ReturnType<AdvancedHost["state"]>>> {
  const feed = await snapshot(pi, ctx);
  if (!feed) return {};
  const out: Partial<ReturnType<AdvancedHost["state"]>> = {};
  const dialog = pendingShellQuestion(feed.pendingQuestion);
  if (dialog) out.dialog = dialog;
  const context = normalizedContext(feed.context);
  if (context) out.context = context;
  if (isObject(feed.model)) {
    const m = feed.model;
    if (typeof m.provider === "string" && typeof m.id === "string") out.model = m.provider + "/" + m.id;
    if (typeof m.effort === "string") out.effort = m.effort;
  }
  if (isObject(feed.stats)) {
    const { input, output, cacheRead, cacheWrite, cost } = feed.stats;
    if ([input,output,cacheRead,cacheWrite].every(v => count(v) !== undefined)) {
      out.usage = {input:count(input)!,output:count(output)!,cacheRead:count(cacheRead)!,cacheWrite:count(cacheWrite)!,cost:number(cost) ?? null};
    }
  }
  const limits = reportedLimits(feed.usage);
  if (limits.length) out.planLimits = limits;
  return out;
}
export async function answerShellQuestion(pi: ExtensionAPI, ctx: ExtensionContext, raw: string, admitted: () => boolean): Promise<boolean> {
  const feed = await snapshot(pi, ctx);
  if (!feed || !admitted()) return false;
  return replyShellQuestion(feed.pendingQuestion, raw);
}
// Never serialize model objects, auth.json, tokens or environment variables.
function providerStatus(ctx: ExtensionContext) {
  const registry = ctx.modelRegistry as unknown as {
    getAll?(): {provider:string}[]; getAvailable?(): {provider:string}[];
    getProviderAuthStatus?(id:string): {configured:boolean;source?:string};
    getProviderDisplayName?(id:string): string;
    isUsingOAuth?(model:{provider:string}): boolean;
  };
  const available = safeRead(() => registry.getAvailable?.() ?? [], []);
  const all = safeRead(() => registry.getAll?.() ?? available, available);
  const byId = new Map<string,{provider:string}>();
  for (const m of [...all,...available]) if (typeof m.provider === "string" && /^[\w.-]{1,128}$/.test(m.provider)) byId.set(m.provider,m);
  return {providers: [...byId].sort(([a],[b]) => a.localeCompare(b)).slice(0,200).map(([id,m]) => {
    const status = safeRead(() => registry.getProviderAuthStatus?.(id), undefined);
    const configured = status ? status.configured === true : available.some(a => a.provider === id);
    const source = configured && ["stored","environment","runtime"].includes(status?.source ?? "") ? status!.source : null;
    return {id, name: text(safeRead(() => registry.getProviderDisplayName?.(id), undefined)) || id, configured, source, oauth: configured && safeRead(() => registry.isUsingOAuth?.(m) === true,false)};
  })};
}
function profileRequest(raw: string | undefined) {
  const v: unknown = JSON.parse(raw ?? "{}");
  if (!isObject(v) || typeof v.profile !== "string" || !/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(v.profile) ||
      !["session","default"].includes(String(v.mode)) || (v.confirmation !== undefined && (typeof v.confirmation !== "string" || v.confirmation.length > 128))) throw Error("Invalid profile request");
  return {profile:v.profile,mode:v.mode,...(typeof v.confirmation === "string" ? {confirmation:v.confirmation} : {})};
}
async function engramGet(route: string): Promise<unknown> {
  const base = process.env.ENGRAM_URL?.trim() || "http://127.0.0.1:" + (/^\d{1,5}$/.test(process.env.ENGRAM_PORT ?? "") ? process.env.ENGRAM_PORT : "7437");
  const url = new URL(base.replace(/\/+$/,"") + route);
  if (!["http:","https:"].includes(url.protocol) || url.username || url.password) throw Error("Engram unavailable on original host");
  try {
    const token = process.env.ENGRAM_HTTP_TOKEN;
    const response = await fetch(url, {redirect:"error",signal:AbortSignal.timeout(8000),headers:token ? {Authorization:"Bearer "+token} : {}});
    if (!response.ok || !response.body) throw Error("Engram unavailable on original host");
    const reader = response.body.getReader();
    const parts:Uint8Array[] = []; let total=0;
    try { for (;;) {const {done,value}=await reader.read(); if(done) break; total+=value.length; if(total>2*1024*1024) throw Error("Engram response too large"); parts.push(value); } }
    finally { await reader.cancel().catch(()=>{}); }
    return JSON.parse(Buffer.concat(parts).toString("utf8"));
  } catch { throw Error("Engram unavailable on original host"); }
}
async function memory(ctx: ExtensionContext, raw?: string) {
  const q: unknown = JSON.parse(raw ?? "{}");
  if (!isObject(q) || typeof q.query !== "string" || q.query.length > 400 || typeof q.all !== "boolean" || !Number.isSafeInteger(q.shown) || Number(q.shown)<1 || Number(q.shown)>600) throw Error("Invalid Engram request");
  const info = await engramGet("/project/current?cwd="+encodeURIComponent(ctx.cwd));
  const project = isObject(info) && typeof info.project === "string" && info.project ? info.project : null;
  if (!q.all && !project) return {project,items:[],more:false};
  const scope = q.all ? "all_projects=true" : "project="+encodeURIComponent(project!);
  const query = q.query.trim(), shown=Number(q.shown);
  const result = await engramGet(query ? "/search?q="+encodeURIComponent(query)+"&"+scope+"&limit=40" : "/observations/recent?"+scope+"&limit="+(shown+1));
  if (!Array.isArray(result)) throw Error("Engram unavailable on original host");
  const items:unknown[]=[];
  // Retain whole observations only; if a single one cannot fit the IPC cap,
  // return an explicit error rather than fabricate a truncated memory.
  for (const item of result.slice(0,query?40:shown)) {
    if (!isObject(item) || !Number.isSafeInteger(item.id)) continue;
    const row = {id:item.id,type:text(item.type),title:text(item.title,1000),content:typeof item.content==="string"?item.content:"",
      project:typeof item.project==="string"?item.project:null,scope:text(item.scope),topic_key:typeof item.topic_key==="string"?item.topic_key:null,
      revision_count:count(item.revision_count)??0,created_at:text(item.created_at),updated_at:text(item.updated_at)};
    if (Buffer.byteLength(JSON.stringify([...items,row]))>48000) {
      if (!items.length) throw Error("Engram unavailable on original host");
      break;
    }
    items.push(row);
  }
  return {project,items,more:!query && result.length>items.length};
}
export async function shellRequest(pi: ExtensionAPI, ctx: ExtensionContext, action: Action, raw?: string): Promise<unknown> {
  switch(action) {
    case "engram": return memory(ctx,raw);
    case "providers": return providerStatus(ctx);
    case "refresh_credentials": {
      const registry = ctx.modelRegistry as unknown as {refresh?(options:{allowNetwork:boolean}):Promise<unknown>};
      if(typeof registry.refresh!=="function") throw Error("Credential refresh unavailable");
      await registry.refresh({allowNetwork:false});
      return providerStatus(ctx);
    }
    case "shell_agents": case "shell_profiles": {
      const feed = await snapshot(pi,ctx);
      const data = feed?.[action==="shell_agents"?"agents":"profiles"];
      if(!isObject(data)) throw Error("Gentle Shell owner unavailable");
      return data;
    }
    case "profile_apply": case "profile_clear": {
      const request = action==="profile_apply"?profileRequest(raw):undefined;
      const service=await discover(pi,ctx,"profiles");
      if(!service) throw Error("Gentle Shell owner unavailable");
      try {
        if (request && service.apply) return await service.apply(request);
        if (!request && service.clear) return await service.clear();
        throw Error("Gentle Shell owner unavailable");
      } finally {safeRead(()=>service.dispose(),undefined);}
    }
    case "refresh_usage": {
      const service=await discover(pi,ctx,"usage");
      if(!service) throw Error("Provider usage refresh unavailable");
      try { if(!service.refresh) throw Error("Provider usage refresh unavailable"); await service.refresh(); return {accepted:true}; }
      finally {safeRead(()=>service.dispose(),undefined);}
    }
    default: throw Error("Gentle Shell owner unavailable");
  }
}
