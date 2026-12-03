import { createConnection, type Socket } from "node:net";
import { localTransport } from "./platform.ts";
import { socketPath, verifySocket } from "./socket-path.ts";
import { readPipeKey, securePipeConnect } from "./pipe-security.ts";

/** Connect to the local runtime, authenticating Windows pipes before exposing the protocol. */
export async function openLocalTransport(instanceId: string): Promise<Socket> {
  const path = socketPath(instanceId);
  const pipe = localTransport() === "pipe";
  if (!pipe) verifySocket(path);
  const socket = pipe ? securePipeConnect(path, instanceId, readPipeKey(instanceId)) : createConnection(path);
  return new Promise((resolve, reject) => {
    const finish = (error?: Error): void => {
      clearTimeout(timer);
      socket.off("error", failed);
      socket.off("close", closed);
      if (error) { socket.destroy(); reject(error); } else resolve(socket);
    };
    const failed = (error: Error): void => finish(error);
    const closed = (): void => finish(new Error("Local transport closed before authentication"));
    const timer = setTimeout(() => finish(new Error("Local transport timed out")), 5000);
    socket.once("error", failed);
    socket.once("close", closed);
    socket.once(pipe ? "secureConnect" : "connect", () => finish());
  });
}
