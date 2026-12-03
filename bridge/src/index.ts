import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";
import { PROTOCOL_VERSION } from "./protocol.ts";
import { createSessionLifecycle, type SessionLifecycle } from "./session.ts";
import { SessionRegistry, type SessionStatus } from "./registry.ts";
import { IpcServer } from "./ipc-server.ts";
import { Transcript } from "./transcript.ts";
import { SessionControl } from "./control.ts";
import { AdvancedControl, launchAgent } from "./advanced.ts";
import { shellDetails, shellRequest, safeRead, normalizedContext, answerShellQuestion } from "./shell-owner.ts";
import { RemoteDialogs, sessionUsage, parsePlanLimits, providerLimits, type PlanLimit } from "./remote-ui.ts";
import { accessSync, constants, statSync } from "node:fs";
import { delimiter, join } from "node:path";
import { SessionManagement } from "./session-management.ts";
import { localDiagnostics } from "./diagnostics.ts";
import { registerInstallation } from "./installation.ts";

export default function gentleSessionBridge(pi: ExtensionAPI): void {
  registerBridge(pi, undefined, (registry) => { registerInstallation(registry.directory); });
}

export function registerBridge(
  pi: ExtensionAPI,
  makeRegistry = () => new SessionRegistry(),
  onReady: (registry: SessionRegistry) => void = () => {},
): void {
  let lifecycle: SessionLifecycle | undefined;
  let registry: SessionRegistry | undefined;
  let server: IpcServer | undefined;
  let status: SessionStatus = "idle";
  let published = false;
  let failure: string | undefined;
  let dialogs: RemoteDialogs | undefined;
  let sessions: SessionManagement | undefined;
  let hostPrompt: { kind: string; title?: string } | null = null;
  let planLimits: PlanLimit[] = [];
  let planUpdatedAt = 0;
  let liveContext: ExtensionContext | undefined;

  function report(error: unknown, ctx: ExtensionContext): void {
    const message = error instanceof Error ? error.message : String(error);
    if (failure !== message && ctx.hasUI) ctx.ui.notify(`Gentle Session Bridge: ${message}`, "warning");
    failure = message;
  }

  function publish(ctx: ExtensionContext, model = ctx.model): void {
    if (!lifecycle || !registry || !server) return;
    try {
      registry.publish(lifecycle, {
        sessionId: ctx.sessionManager.getSessionId(),
        cwd: ctx.cwd,
        model: model ? `${model.provider}/${model.id}` : null,
        status,
        transport: server.transport,
      });
      published = true;
      failure = undefined;
    } catch (error) { published = false; report(error, ctx); }
  }

  async function stop(ctx: ExtensionContext): Promise<void> {
    const oldDialogs = dialogs; dialogs = undefined;
    sessions?.dispose(); sessions = undefined;
    server?.control?.close(); oldDialogs?.cancel();
    hostPrompt = null; planLimits = []; planUpdatedAt = 0;
    liveContext = undefined;
    const oldServer = server;
    const oldRegistry = registry;
    const oldLife = lifecycle;
    server = undefined;
    lifecycle = undefined;
    registry = undefined;
    published = false;
    try { if (oldServer) await oldServer.close(); }
    catch (error) { report(error, ctx); }
    try { if (oldLife && oldRegistry) oldRegistry.remove(oldLife.instanceId); }
    catch (error) { report(error, ctx); }
  }

  const executable = (name: string): boolean => (process.env.PATH ?? "").split(delimiter).filter(Boolean).some(dir =>
    (process.platform === "win32" ? [".exe", ".cmd", ".bat"] : [""]).some(ext => {
      try { const path = join(dir, name + ext); accessSync(path, constants.X_OK); return statSync(path).isFile(); } catch { return false; }
    }));

  // Pi awaits lifecycle handlers. Serialize start/shutdown defensively as well.
  let transition = Promise.resolve();
  function lifecycleTask(task: () => Promise<void>): Promise<void> {
    transition = transition.then(task, task);
    return transition;
  }

  pi.on("session_start", (_event, ctx) => lifecycleTask(async () => {
    await stop(ctx);
    if (!ctx.hasUI) return;
    liveContext = ctx;
    const current = () => liveContext ?? ctx;
    try {
      registry = makeRegistry();
      registry.list();
      lifecycle = createSessionLifecycle();
      status = "idle";
      const transcript = new Transcript(lifecycle.instanceId, ctx.sessionManager.getBranch());
      const control = new SessionControl({
        isIdle: () => current().isIdle() && !hostPrompt && !dialogs?.pending && !sessions?.pending,
        hasPendingMessages: () => current().hasPendingMessages(),
        sendPrompt: (text) => {
          // Host versions may return void or a promise. Report asynchronous rejection
          // without releasing the dispatch reservation or retrying the request.
          void Promise.resolve(pi.sendUserMessage(text)).catch((error: unknown) => report(error, ctx));
        },
        abort: () => { current().abort(); },
      });
      const models = () => {
        const host = current();
        return safeRead(() => { const scoped = host.scopedModels ?? [];
          return scoped.length ? scoped.map(entry => entry.model) : (host.modelRegistry?.getAvailable() ?? []);
        }, []);
      };
      const levels = (): ReturnType<ExtensionAPI["getThinkingLevel"]>[] => {
        const model = current().model;
        if (!model?.reasoning) return ["off"];
        const candidates: ReturnType<ExtensionAPI["getThinkingLevel"]>[] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
        return candidates.filter(level => {
          const mapped = model.thinkingLevelMap?.[level];
          return mapped !== null && ((level !== "xhigh" && level !== "max") || mapped !== undefined);
        });
      };
      const currentDialogs = new RemoteDialogs(() => control.isEnabled);
      dialogs = currentDialogs;
      const management: SessionManagement = new SessionManagement(pi, current, () => control.isEnabled && !hostPrompt && !currentDialogs.pending && sessions === management,
        () => new Set(registry?.list().map(row => row.sessionId) ?? []));
      sessions = management;
      const advanced = new AdvancedControl({
        sessions: management,
        answerDialog: value => currentDialogs.pending ? currentDialogs.answer(value) : answerShellQuestion(pi, current(), value, () => control.isEnabled && dialogs === currentDialogs),
        cwd: ctx.cwd,
        trusted: () => safeRead(() => typeof current().isProjectTrusted === "function" && current().isProjectTrusted(), false),
        launchAvailable: () => executable("gentle-shell") && (process.platform === "win32" || executable("tmux")),
        launch: id => launchAgent(ctx.cwd, id),
        stateDetails: async () => {
          const details = await shellDetails(pi, current());
          if (currentDialogs.pending) details.dialog = currentDialogs.pending;
          return details;
        },
        extra: (action, value) => shellRequest(pi, current(), action, value),
        state: () => ({
          models: models().map(m => ({ provider: m.provider, id: m.id, name: m.name || m.id, reasoning: m.reasoning === true, contextWindow: m.contextWindow })),
          model: current().model ? `${current().model!.provider}/${current().model!.id}` : null,
          effort: safeRead(() => typeof pi.getThinkingLevel === "function" ? pi.getThinkingLevel() : null, null),
          levels: levels(),
          commands: safeRead(() => typeof pi.getCommands === "function" ? pi.getCommands().map(c => c.name) : [], []),
          context: normalizedContext(safeRead(() => current().getContextUsage?.(), undefined)),
          usage: safeRead(() => sessionUsage(current().sessionManager.getEntries?.() ?? current().sessionManager.getBranch()), null),
          planLimits: Date.now() - planUpdatedAt <= 300000 ? planLimits.filter(limit => limit.resetAt === undefined || limit.resetAt > Date.now()).map(limit => ({...limit, fetchedAt: limit.fetchedAt ?? planUpdatedAt})) : [],
          dialog: currentDialogs.pending,
          hostPrompt,
        }),
        ...(typeof pi.setModel === "function" ? { setModel: async (key: string) => {
          const model = models().find(m => `${m.provider}/${m.id}` === key);
          if (!model) return false;
          const ok = await pi.setModel(model);
          if (ok) publish(current(), model);
          return ok;
        } } : {}),
        ...(typeof pi.setThinkingLevel === "function" ? { setEffort: (level: string) => {
          const supported = levels().find(item => item === level);
          if (supported === undefined) throw new Error("Unsupported effort");
          pi.setThinkingLevel(supported);
        } } : {}),
        ...(typeof pi.setSessionName === "function" ? { rename: (name: string) => pi.setSessionName(name) } : {}),
        ...(typeof ctx.compact === "function" ? { compact: () => new Promise<void>((resolve, reject) => {
          current().compact({ onComplete: () => resolve(), onError: reject });
        }) } : {}),
      }, () => control.isEnabled, () => control.reserveAdvanced());
      // Control starts enabled; the original TUI can revoke it for this runtime.
      server = await IpcServer.start(lifecycle.instanceId, (error) => report(error, ctx), transcript, control, advanced);
      publish(ctx);
      if (!published) { await stop(ctx); return; }
      // Discovery through the existing registry remains usable if the locator fails.
      try { onReady(registry); }
      catch (error) { report(error, ctx); }
    } catch (error) { report(error, ctx); await stop(ctx); }
  }));
  pi.on("session_shutdown", (_event, ctx) => lifecycleTask(() => stop(ctx)));
  pi.on("agent_start", (_event, ctx) => { liveContext = ctx; status = "working"; publish(ctx); server?.control?.agentStarted(); server?.transcript.agent(true); });
  pi.on("agent_end", (_event, ctx) => {
    liveContext = ctx;
    server?.control?.agentEnded();
    status = "idle"; publish(ctx);
    server?.transcript.reconcile(ctx.sessionManager.getBranch());
    server?.transcript.agent(false);
  });
  pi.on("message_start", (event) => { server?.transcript.message("start", event.message); });
  pi.on("message_update", (event) => { server?.transcript.message("update", event.message); });
  pi.on("message_end", (event) => { server?.transcript.message("end", event.message); });
  pi.on("tool_execution_start", (event) => { server?.transcript.tool("start", event); });
  pi.on("tool_execution_update", (event) => { server?.transcript.tool("update", event); });
  pi.on("tool_execution_end", (event) => { server?.transcript.tool("end", event); });
  pi.on("session_tree", (_event, ctx) => { server?.transcript.reconcile(ctx.sessionManager.getBranch()); });
  pi.on("session_compact", (_event, ctx) => { server?.transcript.reconcile(ctx.sessionManager.getBranch(), true, true); });
  pi.on("model_select", (event, ctx) => {
    liveContext = ctx;
    planLimits = []; planUpdatedAt = 0;
    publish(ctx, event.model);
  });
  pi.on("after_provider_response", (event, ctx) => {
    if (!server || !ctx.model) return;
    liveContext = ctx;
    const limits = providerLimits(ctx.model.provider, event.headers);
    if (limits.length) { planLimits = limits; planUpdatedAt = Date.now(); }
  });
  pi.on("ui_prompt_start", (event) => { hostPrompt = { kind: event.kind, title: event.title?.slice(0, 160) }; });
  pi.on("ui_prompt_end", () => { hostPrompt = null; });
  // Ordinary custom prompts remain terminal-only. The first-party ask tools
  // expose their own answer handles via the session owner; cooperative dialogs
  // may also explicitly delegate through this event.
  pi.events?.on("gentle-session-bridge:dialog:v1", value => {
    if (dialogs) dialogs.request(value);
    else if (typeof value === "object" && value !== null && "complete" in value && typeof value.complete === "function") value.complete({ status: "cancelled" });
  });
  pi.events?.on("gentle-session-bridge:plan-limits:v1", value => { if (server) { planLimits = parsePlanLimits(value); planUpdatedAt = Date.now(); } });

  pi.registerCommand("gentle-session-bridge", {
    description: "Show bridge status, diagnostics or enable/disable/reset external control",
    handler: async (args, ctx) => {
      if (!ctx.hasUI) return;
      const action = args.trim();
      if (action.startsWith("dispatch-")) {
        if (!await sessions?.dispatch(action.slice("dispatch-".length), ctx)) ctx.ui.notify("No matching remote session request", "warning");
        return;
      }
      const control = server?.control;
      if (action === "enable" || action === "disable") {
        if (!control) { ctx.ui.notify("Gentle Session Bridge: control unavailable", "warning"); return; }
        control.setEnabled(action === "enable");
        if (action === "disable") dialogs?.cancel();
        ctx.ui.notify(`Gentle Session Bridge: external control ${control.isEnabled ? "enabled" : "disabled"}`, "info");
        return;
      }
      if (action === "cancel-dialog") { dialogs?.cancel(); return; }
      if (action === "reset-control") {
        const cleared = control?.clearUnconfirmed();
        ctx.ui.notify(cleared ? "Gentle Session Bridge: unconfirmed dispatch cleared" : "Gentle Session Bridge: no safe dispatch reset available", cleared ? "info" : "warning");
        return;
      }
      if (action === "diagnose") {
        try {
          const d = localDiagnostics(registry?.directory, lifecycle?.instanceId);
          ctx.ui.notify(`Bridge diagnostic: ${d.platform}/${d.runtime}; PID ${d.pid}; instance ${d.instanceId ?? "none"}`, "info");
          ctx.ui.notify(`Registry: ${d.registryPath}; record exists: ${d.recordExists ?? "n/a"}; IDs: ${d.registry.ids.length}`, "info");
          if (d.credentialsPath) ctx.ui.notify(`Credentials: ${d.credentialsPath}; key exists: ${d.credentialExists ?? "n/a"}`, "info");
          ctx.ui.notify(`LOCALAPPDATA: ${d.localAppData ?? "(unset)"}; process identity: ${d.processInfo?.identity ?? d.processError ?? "unavailable"}; published: ${published}`, "info");
          if (failure) ctx.ui.notify(`Last bridge error: ${failure}`, "warning");
        } catch (error) { report(error, ctx); }
        return;
      }
      if (action) { ctx.ui.notify("Usage: /gentle-session-bridge [enable|disable|cancel-dialog|reset-control|diagnose]", "warning"); return; }
      const state = published && server ? `active; discovery enabled; external control ${server.control?.isEnabled ? "enabled" : "disabled"}; transport ${server.transport}` : "inactive; discovery unavailable; transport disabled";
      ctx.ui.notify(`Gentle Session Bridge: ${state}; protocol v${PROTOCOL_VERSION}`, "info");
    },
  });
}
