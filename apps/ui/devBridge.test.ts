// The dev bridge against a stand-in for the host: a socket that answers every request. What
// is tested is what a page in a browser lives through when the host stops and comes back.

import { mkdtempSync, rmSync } from "node:fs";
import { createServer as createHttp, type Server as HttpServer } from "node:http";
import { createServer, type Server, type Socket } from "node:net";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { devBridge, HostSocket } from "./devBridge";
import { ShellLink } from "./src/host/link";
import { PROTOCOL_VERSION } from "./src/host/protocol";

/** A host that says hello and answers `ok` to everything else, until it is stopped. */
class StandIn {
  private server: Server | null = null;
  private readonly sockets = new Set<Socket>();
  /** Every request it was sent, by its `op`. */
  readonly heard: string[] = [];
  /** Every raw request frame it received. */
  readonly frames: Array<Record<string, unknown>> = [];
  hello: Record<string, unknown> = { kind: "hello", protocol_version: 2, host_version: "stand-in", host_pid: 1 };

  constructor(readonly path: string) {}

  start(): Promise<void> {
    return new Promise((ready) => {
      const server = createServer((socket) => {
        this.sockets.add(socket);
        socket.setEncoding("utf8");
        let buffered = "";
        socket.on("data", (chunk: string) => {
          buffered += chunk;
          let end = buffered.indexOf("\n");
          while (end >= 0) {
            const frame = JSON.parse(buffered.slice(0, end)) as { id: number; op: string } & Record<string, unknown>;
            buffered = buffered.slice(end + 1);
            end = buffered.indexOf("\n");
            this.heard.push(frame.op);
            this.frames.push(frame);
            const answer = frame.op === "hello" ? this.hello : { kind: "ok" };
            socket.write(`${JSON.stringify({ ...answer, frame: "response", id: frame.id })}\n`);
          }
        });
        socket.on("close", () => this.sockets.delete(socket));
        socket.on("error", () => undefined);
      });
      this.server = server;
      server.listen(this.path, ready);
    });
  }

  /** Says something by itself to everyone connected. */
  say(event: Record<string, unknown>): void {
    for (const socket of this.sockets) {
      socket.write(`${JSON.stringify({ ...event, frame: "event" })}\n`);
    }
  }

  stop(): Promise<void> {
    return new Promise((done) => {
      for (const socket of this.sockets) {
        socket.destroy();
      }
      this.sockets.clear();
      if (!this.server) {
        done();
        return;
      }
      this.server.close(() => done());
      this.server = null;
    });
  }
}

async function until(what: () => boolean, ms = 2000): Promise<boolean> {
  const giveUp = Date.now() + ms;
  while (Date.now() < giveUp) {
    if (what()) {
      return true;
    }
    await new Promise((done) => setTimeout(done, 10));
  }
  return what();
}

let dir = "";
let host: StandIn;

beforeEach(async () => {
  dir = mkdtempSync(join(tmpdir(), "cf4-bridge-"));
  host = new StandIn(join(dir, "host.sock"));
  await host.start();
});

afterEach(async () => {
  await host.stop();
  rmSync(dir, { recursive: true, force: true });
});

describe("the dev bridge's connection to the host", () => {
  it("answers a page's requests through one connection and opts into global host events", async () => {
    const bridge = new HostSocket(host.path);
    expect(await bridge.hello()).toMatchObject({ kind: "hello" });
    expect(await bridge.request({ op: "ping" })).toEqual({ kind: "ok" });
    expect(host.heard).toEqual(["hello", "ping"]);
    expect(host.frames[0]).toMatchObject({
      op: "hello",
      protocol_version: PROTOCOL_VERSION,
      client_name: "the dev bridge",
      subscribe_events: true,
    });
    bridge.end();
  });

  it.each([
    { kind: "hello", capabilities: "question-dismiss" },
    { kind: "hello", capabilities: ["question-dismiss", null] },
    { kind: "ok", capabilities: ["question-dismiss"] },
  ])("ignores invalid capability reports in %j", async (hello) => {
    host.hello = hello;
    const bridge = new HostSocket(host.path);
    expect(await bridge.hello()).toMatchObject({ capabilities: [] });
    bridge.end();
  });

  it("says the host is gone once when it stops, and not again for each try that finds no host", async () => {
    const bridge = new HostSocket(host.path);
    let gone = 0;
    bridge.onGone(() => (gone += 1));
    await bridge.hello();
    await host.stop();
    expect(await until(() => gone === 1)).toBe(true);
    // A page asks again and again while the host is away.
    for (let tries = 0; tries < 3; tries += 1) {
      await expect(bridge.hello()).rejects.toThrow();
    }
    expect(gone).toBe(1);
    bridge.end();
  });

  it("answers what was asked of a host that stopped before it answered", async () => {
    const bridge = new HostSocket(host.path);
    await bridge.hello();
    await host.stop();
    expect(await bridge.request({ op: "ping" })).toMatchObject({ kind: "error" });
    bridge.end();
  });

  it("goes on answering after the host came back", async () => {
    const bridge = new HostSocket(host.path);
    expect(await bridge.hello()).toMatchObject({ capabilities: [] });
    await host.stop();
    await expect(bridge.hello()).rejects.toThrow();
    host.hello["capabilities"] = ["question-dismiss"];
    await host.start();
    expect(await bridge.hello()).toMatchObject({ capabilities: ["question-dismiss"] });
    expect(await bridge.request({ op: "ping" })).toEqual({ kind: "ok" });
    bridge.end();
  });

  it("is not told that the host is gone by a connection it replaced itself", async () => {
    const bridge = new HostSocket(host.path);
    let gone = 0;
    bridge.onGone(() => (gone += 1));
    await bridge.hello();
    // A page loaded again says hello again: the bridge takes a new connection.
    await bridge.hello();
    const answers = await Promise.all([bridge.request({ op: "ping" }), bridge.request({ op: "ping" })]);
    expect(answers).toEqual([{ kind: "ok" }, { kind: "ok" }]);
    // The replaced connection's end has come by now, and took nothing with it.
    await new Promise((done) => setTimeout(done, 50));
    expect(gone).toBe(0);
    expect(await bridge.request({ op: "ping" })).toEqual({ kind: "ok" });
    bridge.end();
  });

  it("passes on what the host says by itself", async () => {
    const bridge = new HostSocket(host.path);
    const said: unknown[] = [];
    bridge.onEvent((event) => said.push(event));
    await bridge.hello();
    host.say({ event: "boardChanged", project: "p", change: 3 });
    expect(await until(() => said.length === 1)).toBe(true);
    expect(said[0]).toEqual({ event: "boardChanged", project: "p", change: 3 });
    bridge.end();
  });
});

describe("a page that reaches the host through the dev server", () => {
  let http: HttpServer;
  let base = "";
  let word = "";

  beforeEach(async () => {
    process.env["CF4_DEV_BRIDGE"] = "1";
    process.env["CF4_SOCKET"] = host.path;
    const plugin = devBridge();
    word = (JSON.parse(((plugin.config as () => { define: Record<string, string> })().define["__CF4_DEV_BRIDGE__"] ?? '""')) as string) ?? "";
    let handler: ((request: unknown, response: unknown, next: () => void) => void) | null = null;
    (plugin.configureServer as (server: unknown) => void)({ middlewares: { use: (given: typeof handler) => (handler = given) } });
    http = createHttp((request, response) => handler?.(request, response, () => response.end()));
    await new Promise<void>((ready) => http.listen(0, "127.0.0.1", ready));
    base = `http://127.0.0.1:${(http.address() as AddressInfo).port}`;
  });

  afterEach(async () => {
    delete process.env["CF4_DEV_BRIDGE"];
    delete process.env["CF4_SOCKET"];
    http.closeAllConnections();
    await new Promise((done) => http.close(done));
  });

  const call = (path: string, init: RequestInit = {}) => fetch(`${base}${path}`, { ...init, headers: { "x-cf4-dev": word } });

  it("is refused without the word the dev server made up", async () => {
    expect((await fetch(`${base}/__host/connect`, { method: "POST" })).status).toBe(403);
  });

  it("returns an anonymous hello over HTTP for legacy and capability-aware hosts", async () => {
    host.hello = {
      ...host.hello,
      host_id: "private-host",
      boot_id: "private-boot",
      os: "linux",
      arch: "x86_64",
      hostname: "private-name",
      home_dir: "/private/home",
      extra: "private-detail",
    };
    const connect = async () => (await call("/__host/connect", { method: "POST" })).json();
    const anonymous = {
      kind: "hello",
      protocol_version: PROTOCOL_VERSION,
      min_protocol: PROTOCOL_VERSION,
      max_protocol: PROTOCOL_VERSION,
      host_id: "",
      boot_id: "",
      host_version: "through the dev bridge",
      host_pid: 0,
      os: "unknown",
      arch: "",
      hostname: "",
      home_dir: "",
      path_sep: "/",
      max_frame_bytes: 1_048_576,
    };
    expect(await connect()).toStrictEqual({ ...anonymous, capabilities: [] });
    host.hello["capabilities"] = ["question-dismiss"];
    expect(await connect()).toStrictEqual({ ...anonymous, capabilities: ["question-dismiss"] });
  });

  it("gives the link only the current socket's capabilities", async () => {
    host.hello["capabilities"] = ["global-rules", "question-dismiss"];
    const link = new ShellLink({
      connect: async () => (await call("/__host/connect", { method: "POST" })).json(),
      request: async (request) => (await call("/__host/request", { method: "POST", body: JSON.stringify(request) })).json(),
    });
    const dismiss = () =>
      link.request({
        op: "board",
        project: "demo",
        member: null,
        session: null,
        call: { call: "questionDismiss", message_id: "m-2" },
      });
    try {
      expect(await until(() => link.state().kind === "connected")).toBe(true);
      expect(link.state()).toMatchObject({
        host: { hostId: "", bootId: "", capabilities: ["global-rules", "question-dismiss"] },
      });
      await expect(dismiss()).resolves.toEqual({ kind: "ok" });

      host.hello["capabilities"] = ["global-rules"];
      link.retryNow();
      expect(await until(() => link.state().kind === "connected")).toBe(true);
      expect(link.state()).toMatchObject({ host: { capabilities: ["global-rules"] } });
      await expect(dismiss()).rejects.toThrow(/does not support dismissing questions/);
      expect(host.heard).toEqual(["hello", "board", "hello"]);
    } finally {
      link.dispose();
    }
  });

  it("is sent that the host is gone, and its stream of what the host says ends there", async () => {
    expect((await call("/__host/connect", { method: "POST" })).status).toBe(200);
    const events = await call("/__host/events");
    const reader = events.body?.getReader();
    const text = new TextDecoder();
    await host.stop();
    let read = "";
    let ended = false;
    const giveUp = Date.now() + 2000;
    while (!ended && Date.now() < giveUp) {
      const next = await Promise.race([reader?.read(), new Promise<undefined>((done) => setTimeout(() => done(undefined), 200))]);
      if (next?.value) {
        read += text.decode(next.value);
      }
      ended = next?.done === true;
    }
    expect(read.trim().split("\n")).toEqual(['{"kind":"gone"}']);
    // The stream is over: a page that connects again holds one stream, not one more each time.
    expect(ended).toBe(true);
  });

  it("says why when no host answers, and connects once one does", async () => {
    await host.stop();
    const refused = await call("/__host/connect", { method: "POST" });
    expect(refused.status).toBe(502);
    await host.start();
    expect((await call("/__host/connect", { method: "POST" })).status).toBe(200);
    const answer = await call("/__host/request", { method: "POST", body: JSON.stringify({ op: "ping" }) });
    expect(await answer.json()).toEqual({ kind: "ok" });
  });
});
