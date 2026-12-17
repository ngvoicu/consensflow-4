// For development only: lets the pages, run in a plain browser by `vite`, reach a real host.
// It is off unless CF4_DEV_BRIDGE=1, it is not part of the window that is built, and every
// request must carry a word made up when the dev server starts, so that no other page open
// in a browser can speak to the host through it.

import { randomBytes } from "node:crypto";
import type { IncomingMessage, ServerResponse } from "node:http";
import { connect, type Socket } from "node:net";
import { homedir } from "node:os";
import { join } from "node:path";
import type { Plugin } from "vite";

import type { HostResponse } from "./src/bindings/HostResponse";
import { PROTOCOL_VERSION as PROTOCOL } from "./src/host/protocol";

// A frame on the host's socket: one line of JSON, with the request, the answer or the event
// laid flat beside what kind of frame it is.
type Frame = { frame: "request" | "response" | "event"; id?: number } & Record<string, unknown>;

const GONE = { kind: "error", code: "gone", message: "the host is gone" };

/**
 * The bridge's connection to the host's socket, speaking its lines of JSON. One at a time:
 * a page that says hello again gets a new one. What is waited for is waited for on the
 * connection it was asked on, and ends with that connection and no other.
 */
export class HostSocket {
  /** The connection in use, once it has said hello. */
  private socket: Socket | null = null;
  private pending = new Map<number, { on: Socket; answer: (res: unknown) => void }>();
  private nextId = 1;
  private listeners = new Set<(event: unknown) => void>();
  private goneListeners = new Set<() => void>();

  constructor(private readonly path: string) {}

  /** A new connection that has said hello; refused with the reason when there is none. */
  private open(): Promise<{ socket: Socket; capabilities: string[] }> {
    return new Promise((ready, refused) => {
      const socket = connect(this.path);
      socket.setEncoding("utf8");
      let buffered = "";
      // No host there: the try failed, and no page is told that a host is gone.
      socket.once("error", (why) => refused(why));
      socket.once("connect", () => {
        void this.ask(socket, {
          op: "hello",
          protocol_version: PROTOCOL,
          client_name: "the dev bridge",
          subscribe_events: true,
        }).then((answer) => {
          const said = answer as { kind?: string; message?: string; capabilities?: unknown };
          // A host of another protocol says so here, and that is the reason to show.
          if (said.kind === "error") {
            socket.destroy();
            refused(new Error(said.message ?? "the host refused the hello"));
          } else {
            const caps = said.kind === "hello" ? said.capabilities : undefined;
            const capabilities = Array.isArray(caps) && caps.every((cap) => typeof cap === "string") ? caps : [];
            ready({ socket, capabilities });
          }
        });
      });
      socket.on("data", (chunk: string) => {
        buffered += chunk;
        let end = buffered.indexOf("\n");
        while (end >= 0) {
          const line = buffered.slice(0, end);
          buffered = buffered.slice(end + 1);
          end = buffered.indexOf("\n");
          if (line.trim() === "") {
            continue;
          }
          const { frame, id, ...rest } = JSON.parse(line) as Frame;
          if (frame === "response" && typeof id === "number") {
            this.pending.get(id)?.answer(rest);
            this.pending.delete(id);
          } else if (frame === "event" && socket === this.socket) {
            for (const listener of this.listeners) {
              listener(rest);
            }
          }
        }
      });
      socket.once("close", () => this.closed(socket));
    });
  }

  /** A connection ended: what was asked on it is answered, and nothing else is touched. */
  private closed(socket: Socket): void {
    for (const [id, waiting] of this.pending) {
      if (waiting.on === socket) {
        waiting.answer(GONE);
        this.pending.delete(id);
      }
    }
    // Only the connection in use is the host's being gone: one this bridge replaced, or a
    // try that never got as far as hello, is not.
    if (socket === this.socket) {
      this.socket = null;
      for (const listener of this.goneListeners) {
        listener();
      }
    }
  }

  private ask(socket: Socket, req: unknown): Promise<unknown> {
    const id = this.nextId++;
    return new Promise((answer) => {
      this.pending.set(id, { on: socket, answer });
      const frame: Frame = { ...(req as Record<string, unknown>), frame: "request", id };
      socket.write(`${JSON.stringify(frame)}\n`);
    });
  }

  /** One request to the host; answered as an error when there is no connection. */
  async request(req: unknown): Promise<unknown> {
    const socket = this.socket;
    return socket ? this.ask(socket, req) : GONE;
  }

  /** A page says hello: the bridge takes a new connection, and drops the one it had. */
  async hello(): Promise<Extract<HostResponse, { kind: "hello" }>> {
    const { socket, capabilities } = await this.open();
    const old = this.socket;
    this.socket = socket;
    old?.destroy();
    return {
      kind: "hello",
      protocol_version: PROTOCOL,
      min_protocol: PROTOCOL,
      max_protocol: PROTOCOL,
      host_id: "",
      boot_id: "",
      host_version: "through the dev bridge",
      host_pid: 0,
      // ShellLink retains capabilities for anonymous hosts when the OS field is nonempty.
      os: "unknown",
      arch: "",
      hostname: "",
      home_dir: "",
      path_sep: "/",
      capabilities,
      max_frame_bytes: 1_048_576,
    };
  }

  /** Ends the connection in use, as the host's going would. */
  end(): void {
    this.socket?.destroy();
  }

  onEvent(listener: (event: unknown) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  onGone(listener: () => void): () => void {
    this.goneListeners.add(listener);
    return () => this.goneListeners.delete(listener);
  }
}

function body(request: IncomingMessage): Promise<string> {
  return new Promise((done) => {
    let text = "";
    request.setEncoding("utf8");
    request.on("data", (chunk: string) => (text += chunk));
    request.on("end", () => done(text));
  });
}

export function devBridge(): Plugin {
  const on = process.env["CF4_DEV_BRIDGE"] === "1";
  const word = on ? randomBytes(24).toString("hex") : "";
  const socketPath =
    process.env["CF4_SOCKET"] ?? join(process.env["CONSENSFLOW4_HOME"] ?? join(homedir(), ".consensflow4"), "host.sock");
  return {
    name: "cf4-dev-bridge",
    apply: "serve",
    config() {
      return { define: { __CF4_DEV_BRIDGE__: JSON.stringify(word) } };
    },
    configureServer(server) {
      if (!on) {
        return;
      }
      const host = new HostSocket(socketPath);
      server.middlewares.use(async (request: IncomingMessage, response: ServerResponse, next: () => void) => {
        const url = new URL(request.url ?? "/", "http://localhost");
        if (!url.pathname.startsWith("/__host/")) {
          next();
          return;
        }
        // Only the pages this server itself serves know the word.
        if (request.headers["x-cf4-dev"] !== word) {
          response.statusCode = 403;
          response.end("not allowed");
          return;
        }
        try {
          if (url.pathname === "/__host/connect" && request.method === "POST") {
            response.setHeader("content-type", "application/json");
            response.end(JSON.stringify(await host.hello()));
          } else if (url.pathname === "/__host/request" && request.method === "POST") {
            const answer = await host.request(JSON.parse(await body(request)));
            response.setHeader("content-type", "application/json");
            response.end(JSON.stringify(answer));
          } else if (url.pathname === "/__host/events" && request.method === "GET") {
            // One line of JSON for each thing the host says, for as long as the page reads.
            response.setHeader("content-type", "application/x-ndjson");
            response.setHeader("cache-control", "no-store");
            response.flushHeaders();
            const send = (message: unknown) => response.write(`${JSON.stringify(message)}\n`);
            const stopEvents = host.onEvent((event) => send({ kind: "event", event }));
            // The stream is one connection's: it ends when the host is gone. A page that
            // connects again asks for a new one, and holds no stream it no longer reads.
            const stopGone = host.onGone(() => {
              stopEvents();
              stopGone();
              send({ kind: "gone" });
              response.end();
            });
            request.on("close", () => {
              stopEvents();
              stopGone();
            });
          } else {
            response.statusCode = 404;
            response.end();
          }
        } catch (error) {
          response.statusCode = 502;
          response.end(error instanceof Error ? error.message : String(error));
        }
      });
    },
  };
}
