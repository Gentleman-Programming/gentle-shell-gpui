import { existsSync, readdirSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { defaultRegistryPath, readProcessInfo } from "./registry.ts";
import { windowsStateRoot } from "./platform.ts";

const ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
function entries(directory: string, suffix: string): { exists: boolean; ids: string[]; error?: string } {
  try {
    const ids = readdirSync(directory, { withFileTypes: true })
      .filter(e => e.isFile() && e.name.endsWith(suffix) && ID.test(e.name.slice(0, -suffix.length)))
      .map(e => e.name.slice(0, -suffix.length)).sort();
    return { exists: true, ids };
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return { exists: false, ids: [] };
    return { exists: existsSync(directory), ids: [], error: error instanceof Error ? error.message : String(error) };
  }
}

/** Read-only local diagnostics: never read or emit credential contents or reap sessions. */
export function localDiagnostics(registryPath = defaultRegistryPath(), instanceId?: string) {
  const credentialsPath = process.platform === "win32" ? join(windowsStateRoot(), "credentials") : undefined;
  let processInfo: ReturnType<typeof readProcessInfo> | undefined;
  let processError: string | undefined;
  try { processInfo = readProcessInfo(process.pid); }
  catch (error) { processError = error instanceof Error ? error.message : String(error); }
  const registry = entries(registryPath, ".json");
  const credentials = credentialsPath ? entries(credentialsPath, ".key") : undefined;
  return {
    platform: process.platform, runtime: process.versions.bun ? "bun" : "node", executable: process.execPath,
    pid: process.pid, processInfo, processError, home: homedir(),
    localAppData: process.platform === "win32" ? process.env.LOCALAPPDATA ?? null : undefined,
    registryPath, registry, credentialsPath, credentials,
    instanceId, recordExists: instanceId ? registry.ids.includes(instanceId) : undefined,
    credentialExists: instanceId && credentials ? credentials.ids.includes(instanceId) : undefined,
  };
}
