import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Terminal } from "@xterm/headless";
import { describe, expect, it } from "vitest";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { PaneSummary } from "../bindings/PaneSummary";
import { type Bridge, toBase64 } from "../host/bridge";
import { PaneSession, type Screen, usableGrid } from "./paneSession";

// A pane mounted hidden (Lead, Chief or Counsel not on screen) has no box to fit to: xterm.js
// keeps its 80 × 24 default. Its history was drawn at the pane's own size, and written into
// 80 × 24 it wraps and scrolls into something the program never drew (`B1`).
const claude = new Uint8Array(readFileSync(fileURLToPath(new URL("./replays/claude.bin", import.meta.url))));
const PANE = { cols: 120, rows: 40 };

const summary = (seq: number): PaneSummary => ({
  paneId: "p1",
  alive: true,
  exitCode: null,
  cols: PANE.cols,
  rows: PANE.rows,
  seq,
  rootStatus: null,
  subStatuses: [],
});

/** A host that answers every `paneAttach` with the given history, plain or in chunks. */
class Replaying implements Bridge {
  private listeners = new Set<(event: HostEvent) => void>();
  constructor(
    private readonly history: Uint8Array,
    private readonly chunked: boolean,
  ) {}
  async request(request: HostRequest): Promise<HostResponse> {
    if (request.op !== "paneAttach") return { kind: "ok" };
    const end = this.history.length;
    if (this.chunked) {
      const half = Math.floor(end / 2);
      setTimeout(() => {
        for (const [start, stop, done] of [[0, half, false], [half, end, true]] as const) {
          for (const listener of this.listeners) {
            listener({ event: "paneReplayChunk", pane_id: "p1", attach: 1, start_seq: start, end_seq: stop, data_base64: toBase64(this.history.subarray(start, stop)), done, truncated: false });
          }
        }
      }, 0);
    }
    return {
      kind: "paneAttached",
      pane: summary(end),
      replay_base64: this.chunked ? "" : toBase64(this.history),
      replay_end_seq: end,
      truncated: false,
      attach: 1,
      replay_chunked: this.chunked,
    };
  }
  onEvent(listener: (event: HostEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
}

/** A headless terminal as a hidden pane's: never fitted, so it only takes the size it is given. */
function hiddenScreen(takesSize: boolean) {
  const terminal = new Terminal({ cols: 80, rows: 24, scrollback: 10000, allowProposedApi: true });
  let written = Promise.resolve();
  const screen: Screen = {
    write: (data) => {
      written = written.then(() => new Promise<void>((done) => terminal.write(data, done)));
    },
    reset: () => terminal.reset(),
  };
  if (takesSize) {
    screen.size = (cols, rows) => terminal.resize(cols, rows);
  }
  return { terminal, screen, drawn: () => written };
}

function lines(terminal: Terminal): string[] {
  const buffer = terminal.buffer.active;
  const out: string[] = [];
  for (let at = 0; at < buffer.length; at += 1) {
    out.push(buffer.getLine(at)?.translateToString(true) ?? "");
  }
  return out;
}

async function drawnAtPaneSize(): Promise<string[]> {
  const terminal = new Terminal({ cols: PANE.cols, rows: PANE.rows, scrollback: 10000, allowProposedApi: true });
  await new Promise<void>((done) => terminal.write(claude, done));
  return lines(terminal);
}

const settle = () => new Promise((done) => setTimeout(done, 0));

describe("a pane's history shown on a hidden terminal", () => {
  for (const chunked of [false, true]) {
    it(`is drawn at the pane's own size (${chunked ? "in chunks" : "whole"}), as the program drew it`, async () => {
      const expected = await drawnAtPaneSize();
      const { terminal, screen, drawn } = hiddenScreen(true);
      await new PaneSession({ bridge: new Replaying(claude, chunked), paneId: "p1", screen }).attach();
      await settle();
      await drawn();
      expect([terminal.cols, terminal.rows]).toEqual([PANE.cols, PANE.rows]);
      expect(lines(terminal)).toEqual(expected);
    });
  }

  it("is drawn wrong at 80 × 24 without the size, so the test above tests something", async () => {
    const expected = await drawnAtPaneSize();
    const { terminal, screen, drawn } = hiddenScreen(false);
    await new PaneSession({ bridge: new Replaying(claude, false), paneId: "p1", screen }).attach();
    await drawn();
    terminal.resize(PANE.cols, PANE.rows);
    expect(lines(terminal)).not.toEqual(expected);
  });

  it("is given the size before the first write on every path: plain, chunked, and a reboot's full replay", async () => {
    const order: string[] = [];
    const screen: Screen = {
      write: () => order.push("write"),
      reset: () => order.push("reset"),
      size: (cols, rows) => order.push(`size ${cols}x${rows}`),
    };
    await new PaneSession({ bridge: new Replaying(new Uint8Array([104, 105]), false), paneId: "p1", screen }).attach();
    expect(order).toEqual(["size 120x40", "write"]);

    order.length = 0;
    await new PaneSession({ bridge: new Replaying(new Uint8Array([104, 105]), true), paneId: "p1", screen }).attach();
    await settle();
    // Its two chunks are written as one piece.
    expect(order).toEqual(["size 120x40", "write"]);

    order.length = 0;
    const session = new PaneSession({ bridge: new Replaying(new Uint8Array([104, 105]), false), paneId: "p1", screen, hostId: "h", bootId: "b1" });
    await session.attach();
    await session.resyncFor("h", "b2");
    expect(order).toEqual(["size 120x40", "write", "reset", "size 120x40", "write"]);

    // Hidden pane attached before the harness has printed anything still receives the pane's size (`T-133 #1`).
    order.length = 0;
    await new PaneSession({ bridge: new Replaying(new Uint8Array(0), false), paneId: "p1", screen }).attach();
    expect(order).toEqual(["size 120x40"]);
  });
});

describe("a box a terminal is fitted to", () => {
  it("is used only when it holds at least 20 × 4", () => {
    expect(usableGrid(undefined)).toBe(false);
    expect(usableGrid({ cols: 0, rows: 0 })).toBe(false);
    expect(usableGrid({ cols: 19, rows: 40 })).toBe(false);
    expect(usableGrid({ cols: 120, rows: 3 })).toBe(false);
    expect(usableGrid({ cols: 20, rows: 4 })).toBe(true);
    expect(usableGrid({ cols: 120, rows: 40 })).toBe(true);
  });
});
