import { randomUUID } from "node:crypto";
import { isObject } from "./protocol.ts";
import { normalizeQuestions, validateFormAnswer, type FormQuestion, type FormAnswer } from "./interaction.ts";

export type UsageTotals = { input: number; output: number; cacheRead: number; cacheWrite: number; cost: number | null };
/** Same cumulative entry sources as Pi's native footer. Unknown cost remains null. */
export function sessionUsage(entries: readonly unknown[]): UsageTotals | null {
  let found = false, costKnown = false;
  const totals = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, cost: 0 };
  for (const entry of entries) {
    if (!isObject(entry)) continue;
    const msg = isObject(entry.message) ? entry.message : undefined;
    const usage = entry.type === "message" && (msg?.role === "assistant" || msg?.role === "toolResult")
      ? msg.usage : ["usage", "branch_summary", "compaction"].includes(String(entry.type)) ? entry.usage : undefined;
    if (!isObject(usage)) continue;
    for (const field of ["input", "output", "cacheRead", "cacheWrite"] as const) {
      const n = usage[field];
      if (typeof n === "number" && Number.isFinite(n) && n >= 0) { totals[field] += n; found = true; }
    }
    const cost = isObject(usage.cost) ? usage.cost.total : undefined;
    if (typeof cost === "number" && Number.isFinite(cost) && cost >= 0) { totals.cost += cost; costKnown = true; found = true; }
  }
  return found ? { ...totals, cost: costKnown ? totals.cost : null } : null;
}

export interface PlanLimit { provider: string; label: string; percent: number; resetAt?: number; plan?: string; fetchedAt?: number; windowSeconds?: number; status?: string }
export function parsePlanLimits(value: unknown): PlanLimit[] {
  if (!Array.isArray(value)) return [];
  return value.slice(0, 20).flatMap(item => {
    if (!isObject(item) || typeof item.provider !== "string" || typeof item.label !== "string" ||
        typeof item.percent !== "number" || !Number.isFinite(item.percent) || item.percent < 0 || item.percent > 100) return [];
    return [{ provider: item.provider.slice(0, 80), label: item.label.slice(0, 120), percent: item.percent,
      ...(typeof item.plan === "string" && item.plan.trim() ? {plan: item.plan.slice(0,80)} : {}),
      ...(typeof item.fetchedAt === "number" && Number.isSafeInteger(item.fetchedAt) && item.fetchedAt > 0 ? {fetchedAt:item.fetchedAt} : {}),
      ...(typeof item.windowSeconds === "number" && Number.isFinite(item.windowSeconds) && item.windowSeconds > 0 ? {windowSeconds:item.windowSeconds} : {}),
      ...(typeof item.status === "string" ? {status:item.status.slice(0,40)} : {}),
      ...(typeof item.resetAt === "number" && Number.isSafeInteger(item.resetAt) && item.resetAt > 0 ? { resetAt: item.resetAt } : {}) }];
  });
}

/** Only actual provider quota headers; never extrapolate token rate limits or
 * assume primary means a fixed window. No credential/header dump is retained. */
export function providerLimits(provider: string, raw: Record<string, string>): PlanLimit[] {
  const headers = Object.fromEntries(Object.entries(raw).map(([key, value]) => [key.toLowerCase(), value]));
  const numeric = (key: string): number | undefined => {
    const value = headers[key];
    if (typeof value !== "string" || !value.trim()) return undefined;
    const n = Number(value);
    return Number.isFinite(n) && n >= 0 ? n : undefined;
  };
  const row = (label: string, percent: number | undefined, seconds: number | undefined): PlanLimit[] =>
    percent === undefined || percent > 100 ? [] : [{ provider, label, percent,
      ...(seconds !== undefined && Number.isSafeInteger(seconds * 1000) && seconds > 0 ? { resetAt: seconds * 1000 } : {}) }];
  if (provider === "openai-codex" || provider === "openai") {
    return ["primary", "secondary"].flatMap(slot => {
      const prefix = "x-codex-" + slot + "-";
      const minutes = numeric(prefix + "window-minutes");
      if (minutes === 0) return [];
      const label = minutes === undefined ? slot : minutes % 1440 === 0 ? (minutes / 1440) + "d" : minutes % 60 === 0 ? (minutes / 60) + "h" : minutes + "m";
      return row(label, numeric(prefix + "used-percent"), numeric(prefix + "reset-at"));
    });
  }
  if (provider === "anthropic" || provider === "claude") {
    return ["5h", "7d"].flatMap(window => {
      const prefix = "anthropic-ratelimit-unified-" + window + "-";
      const fraction = numeric(prefix + "utilization");
      return row(window, fraction === undefined ? undefined : fraction * 100, numeric(prefix + "reset"));
    });
  }
  return [];
}

export type DialogKind = "confirm" | "select" | "input" | "ask" | "form";
export interface PendingDialog { id: string; kind: DialogKind; title: string; message: string; options: string[]; descriptions?: string[]; custom?: boolean; cancellable?: boolean; questions?: FormQuestion[] }
export type DialogResult = { status: "answered"; value: boolean | string | FormAnswer } | { status: "cancelled" };

/** Cooperative, runtime-local dialogs. The requesting extension explicitly
 * owns the decision; this does not intercept or override another extension's UI. */
export class RemoteDialogs {
  private current: { dialog: PendingDialog; finish: (result: DialogResult) => void } | undefined;
  private readonly enabled: () => boolean;
  constructor(enabled: () => boolean) { this.enabled = enabled; }
  get pending(): PendingDialog | null { return this.current?.dialog ?? null; }
  request(value: unknown): void {
    if (!isObject(value) || typeof value.complete !== "function") return;
    const complete = value.complete as (result: DialogResult) => void;
    const cancel = () => { try { complete({ status: "cancelled" }); } catch { /* extension owns callback */ } };
    if (!this.enabled() || this.current || !["confirm", "select", "input", "form"].includes(String(value.kind)) ||
        typeof value.title !== "string" || value.title.length > 160 ||
        (value.message !== undefined && (typeof value.message !== "string" || value.message.length > 2000))) { cancel(); return; }
    const kind = value.kind as DialogKind;
    const options = kind === "select" && Array.isArray(value.options) ? value.options : [];
    if (kind === "select" && (!options.length || options.length > 30 || !options.every(v => typeof v === "string" && v.length <= 160))) { cancel(); return; }
    const questions = kind === "form" ? normalizeQuestions(value.questions) : undefined;
    if (kind === "form" && !questions) { cancel(); return; }
    const dialog: PendingDialog = { ...(questions ? {questions} : {}), cancellable: true, id: randomUUID(), kind, title: value.title, message: typeof value.message === "string" ? value.message : "", options: options as string[] };
    const signal = value.signal instanceof AbortSignal ? value.signal : undefined;
    if (signal?.aborted) { cancel(); return; }
    const onAbort = () => this.cancel();
    const timer = setTimeout(() => this.cancel(), 90000);
    timer.unref();
    this.current = { dialog, finish: result => {
      clearTimeout(timer); signal?.removeEventListener("abort", onAbort);
      try { complete(result); } catch { /* extension owns callback */ }
    } };
    signal?.addEventListener("abort", onAbort, { once: true });
  }
  answer(raw: string): boolean {
    if (!this.enabled() || !this.current) return false;
    let answer: unknown;
    try { answer = JSON.parse(raw); } catch { return false; }
    const { dialog } = this.current;
    if (!isObject(answer) || answer.id !== dialog.id) return false;
    if (answer.cancel === true) { this.cancel(); return true; }
    const v = answer.value;
    if (dialog.kind === "form") {
      const result = dialog.questions && validateFormAnswer(v, dialog.questions);
      if (!result) return false;
      const pending = this.current;
      this.current = undefined;
      pending.finish({status:"answered", value:result});
      return true;
    }
    if (dialog.kind === "confirm" ? typeof v !== "boolean" :
        dialog.kind === "select" ? typeof v !== "string" || !dialog.options.includes(v) :
        typeof v !== "string" || v.length > 1000 || v.includes("\0")) return false;
    const pending = this.current;
    this.current = undefined;
    pending.finish({ status: "answered", value: v as boolean | string });
    return true;
  }
  cancel(): void {
    const pending = this.current;
    this.current = undefined;
    pending?.finish({ status: "cancelled" });
  }
}
