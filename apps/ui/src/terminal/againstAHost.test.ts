// The window's own session code against a real host, with a shell for a pane: no harness
// and no model. It runs only when it is told where a built host is:
//
//   cargo build -p cf-host -p cf4 && CF4_HOST_BIN=$PWD/target/debug/cf-host pnpm -C apps/ui test againstAHost
//
// (The host wants `cf4` beside it, so both are built.)
//
// The other tests of a session speak to a stand-in that keeps the host's rules as this
// package understands them. This one is there for the rules themselves.

import { type ChildProcess, spawn } from "node:child_process";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { connect, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import { type Bridge, toBase64 } from "../host/bridge";
import { PaneSession, type Screen } from "./paneSession";
import { PROTOCOL_VERSION } from "../host/protocol";

const HOST_BIN = process.env.CF4_HOST_BIN ?? "";

/** One connection to a host's socket: its lines of JSON, as the shell speaks them. */
class Connection implements Bridge {
  wire: string[] = [];
  private pending = new Map<number, (reply: HostResponse) => void>();
  private listeners = new Set<(event: HostEvent) => void>();
  private nextId = 1;
  private buffered = "";

  private constructor(private readonly socket: Socket) {
    socket.setEncoding("utf8");
    socket.on("data", (chunk: string) => {
      this.buffered += chunk;
      let end = this.buffered.indexOf("\n");
      while (end >= 0) {
        const line = this.buffered.slice(0, end);
        this.buffered = this.buffered.slice(end + 1);
        end = this.buffered.indexOf("\n");
        if (line.trim() === "") continue;
        const { frame, id, ...rest } = JSON.parse(line) as { frame: string; id?: number };
        if (frame === "response" && typeof id === "number") {
          this.pending.get(id)?.(rest as HostResponse);
          this.pending.delete(id);
        } else if (frame === "event") {
          for (const listener of this.listeners) listener(rest as HostEvent);
        }
      }
    });
  }

  static async to(path: string): Promise<Connection> {
    const socket = await new Promise<Socket>((ready, refused) => {
      const one = connect(path);
      one.once("connect", () => ready(one));
      one.once("error", refused);
    });
    const connection = new Connection(socket);
    const hello = await connection.request({ op: "hello", protocol_version: PROTOCOL_VERSION, client_name: "the window's tests" });
    if (hello.kind !== "hello") throw new Error(`the host refused the hello: ${JSON.stringify(hello)}`);
    connection.wire = [];
    return connection;
  }

  request(request: HostRequest): Promise<HostResponse> {
    this.wire.push(request.op);
    const id = this.nextId++;
    return new Promise((answer) => {
      this.pending.set(id, answer);
      this.socket.write(`${JSON.stringify({ ...request, frame: "request", id })}\n`);
    });
  }
  onEvent(listener: (event: HostEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
  close(): void {
    this.socket.destroy();
  }
}

class Shown implements Screen {
  text = "";
  write(data: Uint8Array): void {
    this.text += new TextDecoder().decode(data);
  }
  reset(): void {
    this.text = "";
  }
}

const enter = (line: string) => new TextEncoder().encode(`${line}\n`);

async function until(what: () => boolean, ms: number): Promise<boolean> {
  const giveUp = Date.now() + ms;
  while (Date.now() < giveUp) {
    if (what()) return true;
    await new Promise((done) => setTimeout(done, 25));
  }
  return what();
}

describe.skipIf(HOST_BIN === "")("a session of the window's, against a real host", () => {
  let dir = "";
  let host: ChildProcess | null = null;
  let socket = "";

  beforeAll(async () => {
    dir = mkdtempSync(join(tmpdir(), "cf4-ui-"));
    socket = join(dir, "host.sock");
    host = spawn(HOST_BIN, ["--socket", socket], {
      env: { ...process.env, CONSENSFLOW4_HOME: join(dir, "home") },
      stdio: ["ignore", "ignore", "pipe"],
    });
    // A host that will not start says why, and that is what the test fails with.
    let said = "";
    let ended: number | null = null;
    host.stderr?.on("data", (chunk: Buffer) => (said += chunk.toString()));
    host.once("exit", (code) => (ended = code ?? -1));
    const up = await until(() => existsSync(socket) || ended !== null, 10_000);
    if (!up || !existsSync(socket)) {
      throw new Error(`the host at ${HOST_BIN} did not start: ${said.trim() || "it said nothing"}`);
    }
  });

  afterAll(() => {
    host?.kill();
    rmSync(dir, { recursive: true, force: true });
  });

  /** A pane that says back each line it is given. */
  async function aPane(connection: Connection): Promise<string> {
    const reply = await connection.request({
      op: "paneSpawn",
      program: "/bin/sh",
      args: ["-c", 'stty -echo; while read line; do echo "said: $line"; done'],
      cwd: dir,
      env: [],
      cols: 80,
      rows: 24,
    });
    if (reply.kind !== "paneSpawned") throw new Error(`the host answered ${JSON.stringify(reply)}`);
    return reply.pane_id;
  }

  it("goes on showing a pane that is shown afresh, and stops when that showing is ended", async () => {
    const connection = await Connection.to(socket);
    const paneId = await aPane(connection);
    connection.wire = [];

    const old = new PaneSession({ bridge: connection, paneId, screen: new Shown() });
    await old.attach();

    // As the window does it when it fell behind: the old terminal ended and the new one
    // begun in the same moment.
    const screen = new Shown();
    const fresh = new PaneSession({ bridge: connection, paneId, screen });
    const ending = old.detach();
    const showing = fresh.attach();
    await Promise.all([ending, showing]);
    expect(connection.wire).toEqual(["paneAttach", "paneAttach", "paneDetach"]);

    fresh.typed(enter("one"));
    expect(await until(() => screen.text.includes("said: one"), 3000)).toBe(true);

    // Its own ending ends it: the pane goes on, and the window is sent nothing more of it.
    await fresh.detach();
    let after = "";
    const stop = connection.onEvent((event) => {
      if (event.event === "paneOutput" && event.pane_id === paneId) after += event.data_base64;
    });
    await connection.request({ op: "paneInput", pane_id: paneId, data_base64: toBase64(enter("two")) });
    await new Promise((done) => setTimeout(done, 600));
    stop();
    expect(after).toBe("");
    connection.close();
  });

  it("ends at the host a showing whose terminal went before its history came", async () => {
    const connection = await Connection.to(socket);
    const paneId = await aPane(connection);

    const session = new PaneSession({ bridge: connection, paneId, screen: new Shown() });
    const attaching = session.attach();
    await session.detach();
    await attaching;
    // The ending follows the history's arrival; give it its turn on the wire.
    await connection.request({ op: "ping" });

    let after = "";
    const stop = connection.onEvent((event) => {
      if (event.event === "paneOutput" && event.pane_id === paneId) after += event.data_base64;
    });
    await connection.request({ op: "paneInput", pane_id: paneId, data_base64: toBase64(enter("three")) });
    await new Promise((done) => setTimeout(done, 600));
    stop();
    expect(after).toBe("");
    connection.close();
  });
});
