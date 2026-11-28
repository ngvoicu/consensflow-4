// Review of T-19: a pane shown afresh while it is shown, as TerminalPane does when `since`
// counts up (the link fell behind, or the host came back).
import { describe, expect, it } from "vitest";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { PaneSummary } from "../bindings/PaneSummary";
import { type Bridge, toBase64 } from "../host/bridge";
import { PaneSession, type Screen } from "./paneSession";

/**
 * A host as `server.rs` keeps one client: one forwarding task per pane id. An attach puts a
 * new one in its place; a detach ends whichever is there. Output goes only to a pane that
 * has a task.
 */
class OneClient implements Bridge {
  wire: string[] = [];
  private forwarding = new Set<string>();
  private listeners = new Set<(event: HostEvent) => void>();
  private seq = 0;
  async request(request: HostRequest): Promise<HostResponse> {
    this.wire.push(request.op);
    // The shell's commands take a moment each; they reach the host in the order sent.
    await Promise.resolve();
    if (request.op === "paneAttach") {
      this.forwarding.add(request.pane_id);
      const pane = { paneId: request.pane_id, seq: this.seq, alive: true, exitCode: null, rootStatus: null, subStatuses: [] } as unknown as PaneSummary;
      return { kind: "paneAttached", pane, replay_base64: toBase64(new TextEncoder().encode("history ")), truncated: false } as HostResponse;
    }
    if (request.op === "paneDetach") {
      this.forwarding.delete(request.pane_id);
    }
    return { kind: "ok" } as HostResponse;
  }
  onEvent(listener: (event: HostEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
  /** The pane writes something; the host sends it to the client if a task forwards it. */
  output(paneId: string, data: string): void {
    if (!this.forwarding.has(paneId)) return;
    this.seq += data.length;
    const event = { event: "paneOutput", pane_id: paneId, seq: this.seq, data_base64: toBase64(new TextEncoder().encode(data)) } as unknown as HostEvent;
    for (const listener of this.listeners) listener(event);
  }
}

class Shown implements Screen {
  log = "";
  write(data: Uint8Array): void {
    this.log += new TextDecoder().decode(data);
  }
  reset(): void {}
}

describe("a pane shown afresh while it is shown", () => {
  it("goes on showing what the pane writes", async () => {
    const host = new OneClient();
    const first = new Shown();
    const old = new PaneSession({ bridge: host, paneId: "p1", screen: first });
    await old.attach();

    // TerminalPane's effect for the new `since`: the old one's cleanup, then the new one.
    const second = new Shown();
    const fresh = new PaneSession({ bridge: host, paneId: "p1", screen: second });
    const ending = old.detach();
    const showing = fresh.attach();
    await Promise.all([ending, showing]);

    host.output("p1", "the harness asks: run rm -rf build? (y/n)");
    expect(host.wire).toEqual(["paneAttach", "paneAttach", "paneDetach"]);
    expect(second.log).toContain("run rm -rf build?");
  });
});
