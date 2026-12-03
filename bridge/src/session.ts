import { randomUUID } from "node:crypto";

export interface SessionLifecycle {
  readonly instanceId: string;
  readonly startedAt: string;
}

/** Local runtime identity, deliberately distinct from Pi's persisted session ID. */
export function createSessionLifecycle(): SessionLifecycle {
  return Object.freeze({
    instanceId: randomUUID(),
    startedAt: new Date().toISOString(),
  });
}
