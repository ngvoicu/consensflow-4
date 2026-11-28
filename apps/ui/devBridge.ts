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

// The host's protocol as these pages speak it (cf-proto, PROTOCOL_VERSION).
const PROTOCOL = 2;

// A frame on the host's socket: one line of JSON, with the request, the answer or the event
// laid flat beside what kind of frame it is.
type Frame = { frame: "request" | "response" | "event"; id?: number } & Record<string, unknown>;

/** One connection to the host's socket, speaking its lines of JSON. */
class HostSocket {
  private socket: Socket | null = null;
  private pending = new Map<number, (res: unknown) => void>();
  private nextId = 1;
  private buffered = "";
  private listeners = new Set<(event: unknown) => void>();
  private goneListeners = new Set<() => void>();

  constructor(private readonly path: string) {}

  private open(): Promise<void> {
    if (this.socket) {
      return Promise.resolve();
    }
    return new Promise((ready, refused) => {
      const socket = connect(this.path);
      socket.setEncoding("utf8");
      socket.once("error", (why) => {
        this.closed();
        refused(why);
      });
      socket.once("connect", () => {
        this.socket = socket;
        void this.request({ op: "hello", protocol_version: PROTOCOL, client_name: "the dev bridge" }).then((answer) => {
          const said = answer as { kind?: string; message?: string };
          // A host of another protocol says so here, and that is the reason to show.
          if (said.kind === "error") {
            refused(new Error(said.message ?? "the host refused the hello"));
          } else {
            ready();
          }
        });
      });
      socket.on("data", (chunk: string) => {
        this.buffered += chunk;
        let end = this.buffered.indexOf("\n");
        while (end >= 0) {
          const line = this.buffered.slice(0, end);
          this.buffered = this.buffered.slice(end + 1);
          end = this.buffered.indexOf("\n");
          if (line.trim() === "") {
            continue;
          }
          const { frame, id, ...rest } = JSON.parse(line) as Frame;
          if (frame === "response" && typeof id === "number") {
            this.pending.get(id)?.(rest);
            this.pending.delete(id);
          } else if (frame === "event") {
            for (const listener of this.listeners) {
              listener(rest);
            }
          }
        }
      });
      socket.once("close", () => this.closed());
    });
  }

  private closed(): void {
    this.socket = null;
    this.buffered = "";
    for (const answer of this.pending.values()) {
      answer({ kind: "error", code: "gone", message: "the host is gone" });
    }
    this.pending.clear();
    for (const listener of this.goneListeners) {
      listener();
    }
  }

  async request(req: unknown): Promise<unknown> {
    if (!this.socket) {
      await this.open();
    }
    const id = this.nextId++;
    return new Promise((answer) => {
      this.pending.set(id, answer);
      const frame: Frame = { ...(req as Record<string, unknown>), frame: "request", id };
      this.socket?.write(`${JSON.stringify(frame)}\n`);
    });
  }

  async hello(): Promise<unknown> {
    this.socket?.destroy();
    this.socket = null;
    await this.open();
    return { kind: "hello", protocol_version: PROTOCOL, host_version: "through the dev bridge", host_pid: 0 };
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
            const stopGone = host.onGone(() => send({ kind: "gone" }));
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
