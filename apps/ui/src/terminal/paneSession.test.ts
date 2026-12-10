import { describe, expect, it } from "vitest";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { PaneSummary } from "../bindings/PaneSummary";
import { type Bridge, fromBase64, toBase64 } from "../host/bridge";
import { MAX_INPUT_BYTES, PaneSession, type Screen } from "./paneSession";

const text = (value: string) => new TextEncoder().encode(value);
const b64 = (value: string) => toBase64(text(value));

/** A host that answers when the test says so, and says what the test says. */
class FakeHost implements Bridge {
  asked: HostRequest[] = [];
  private waiting: Array<{ request: HostRequest; answer: (reply: HostResponse) => void; fail: (why: Error) => void }> = [];
  private listeners = new Set<(event: HostEvent) => void>();

  request(request: HostRequest): Promise<HostResponse> {
    this.asked.push(request);
    return new Promise((answer, fail) => this.waiting.push({ request, answer, fail }));
  }
  onEvent(listener: (event: HostEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
  say(event: HostEvent): void {
    for (const listener of this.listeners) listener(event);
  }
  listening(): number {
    return this.listeners.size;
  }
  /** Answers the oldest request that waits, or the oldest of one kind. */
  answer(reply: HostResponse, op?: HostRequest["op"]): void {
    const at = op ? this.waiting.findIndex((one) => one.request.op === op) : 0;
    const one = at < 0 ? undefined : this.waiting.splice(at, 1)[0];
    if (!one) throw new Error(`nothing waits for an answer${op ? ` to ${op}` : ""}`);
    one.answer(reply);
  }
  failOldest(why: string): void {
    const one = this.waiting.shift();
    if (!one) throw new Error("nothing waits for an answer");
    one.fail(new Error(why));
  }
  inputs(): string[] {
    return this.asked.flatMap((request) =>
      request.op === "paneInput" ? [new TextDecoder().decode(fromBase64(request.data_base64))] : [],
    );
  }
}

class Shown implements Screen {
  log: string[] = [];
  write(data: Uint8Array): void {
    this.log.push(new TextDecoder().decode(data));
  }
  reset(): void {
    this.log.push("<reset>");
  }
}

const pane = (seq: number): PaneSummary => ({
  paneId: "p1",
  alive: true,
  exitCode: null,
  cols: 100,
  rows: 30,
  seq,
  rootStatus: null,
  subStatuses: [],
});
const attachedWith = (history: string, seq: number, attach = 1, replayEndSeq = seq): HostResponse => ({
  kind: "paneAttached",
  pane: pane(seq),
  replay_base64: b64(history),
  replay_end_seq: replayEndSeq,
  truncated: false,
  attach,
  replay_chunked: false,
});

/**
 * The host as it keeps one window: one sending for each pane the window is shown, each with
 * its number. Showing a pane again puts a new sending in the old one's place; an ending ends
 * the sending it names, or whichever there is when it names none. A pane's output reaches
 * the window only while a sending is there. Requests arrive in the order they were made.
 */
class HostOfOneWindow implements Bridge {
  wire: string[] = [];
  private sendings = new Map<string, number>();
  private showings = 0;
  private listeners = new Set<(event: HostEvent) => void>();
  private seq = 0;

  async request(request: HostRequest): Promise<HostResponse> {
    this.wire.push(request.op);
    await Promise.resolve();
    if (request.op === "paneAttach") {
      this.showings += 1;
      this.sendings.set(request.pane_id, this.showings);
      return { kind: "paneAttached", pane: { ...pane(this.seq), paneId: request.pane_id }, replay_base64: b64("history "), replay_end_seq: this.seq, truncated: false, attach: this.showings, replay_chunked: false };
    }
    if (request.op === "paneDetach") {
      const there = this.sendings.get(request.pane_id);
      if (there !== undefined && (request.attach === null || request.attach === undefined || request.attach === there)) {
        this.sendings.delete(request.pane_id);
      }
    }
    return { kind: "ok" };
  }
  onEvent(listener: (event: HostEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
  /** The pane writes; the host sends it on if the window is shown the pane. */
  writes(paneId: string, data: string): void {
    if (!this.sendings.has(paneId)) return;
    this.seq += data.length;
    for (const listener of this.listeners) listener(output(this.seq, data, paneId));
  }
  shownTo(paneId: string): boolean {
    return this.sendings.has(paneId);
  }
}
const output = (seq: number, data: string, pane_id = "p1"): HostEvent => ({
  event: "paneOutput",
  pane_id,
  start_seq: Math.max(0, seq - data.length),
  seq,
  data_base64: b64(data),
});
/** Lets everything that is ready to run, run. */
const settle = () => new Promise((done) => setTimeout(done, 0));

async function attached() {
  const host = new FakeHost();
  const screen = new Shown();
  const notSent: string[] = [];
  const session = new PaneSession({
    bridge: host,
    paneId: "p1",
    screen,
    onNotSent: (why) => notSent.push(why),
  });
  const attaching = session.attach();
  host.answer(attachedWith("history", 5));
  await attaching;
  return { host, screen, session, notSent };
}

describe("a pane shown afresh", () => {
  it("goes on being shown, though the old terminal's ending arrives after the new one began", async () => {
    // The window shows every terminal afresh when it fell behind or its host came back:
    // the old terminal is ended and the new one begun in the same moment, and the old
    // one's ending waits for what was typed, so it reaches the host second.
    const host = new HostOfOneWindow();
    const old = new PaneSession({ bridge: host, paneId: "p1", screen: new Shown() });
    await old.attach();

    const screen = new Shown();
    const fresh = new PaneSession({ bridge: host, paneId: "p1", screen });
    const ending = old.detach();
    const showing = fresh.attach();
    await Promise.all([ending, showing]);

    expect(host.wire).toEqual(["paneAttach", "paneAttach", "paneDetach"]);
    host.writes("p1", "run rm -rf build? (y/n)");
    expect(screen.log.join("")).toContain("run rm -rf build?");

    // And its own ending ends it.
    await fresh.detach();
    expect(host.shownTo("p1")).toBe(false);
  });

  it("deduplicates live chunks using replay_end_seq so chunks arriving between replay and snapshot are never dropped", async () => {
    const host = new FakeHost();
    const screen = new Shown();
    const session = new PaneSession({ bridge: host, paneId: "p1", screen });
    const attaching = session.attach();
    // Live chunk B (seq 2) arrives while attach is in flight; replay only covers A (replay_end_seq 1)
    // even if pane.seq has already advanced to 2.
    host.say(output(2, "B"));
    host.answer(attachedWith("A", 2, 1, 1));
    await attaching;
    expect(screen.log.join("")).toBe("AB");
  });

  it("is ended at the host when its terminal went before its history came", async () => {
    // A terminal closed while its history is on the way: the host has begun sending by
    // the time it hears of it, and would go on for as long as the window is connected.
    const host = new FakeHost();
    const screen = new Shown();
    const session = new PaneSession({ bridge: host, paneId: "p1", screen });
    const attaching = session.attach();
    await session.detach();
    host.say(output(6, "six"));
    host.answer(attachedWith("history", 5, 7));
    await attaching.catch(() => undefined);
    await settle();
    expect(host.asked.map((request) => request.op)).toEqual(["paneAttach", "paneDetach"]);
    expect(host.asked[1]).toEqual({ op: "paneDetach", pane_id: "p1", attach: 7 });
    // Nothing is written on a terminal that is gone.
    expect(screen.log).toEqual([]);
    expect(host.listening()).toBe(0);
  });

  it("is not left deaf by the answer to an asking that went before it", async () => {
    // Shown, ended before the history came, and shown again: the first asking's answer, an
    // error, arrives while the second waits. It is not the second's to act on.
    const host = new FakeHost();
    const screen = new Shown();
    const session = new PaneSession({ bridge: host, paneId: "p1", screen });
    const first = session.attach();
    await session.detach();
    const second = session.attach();
    await settle();
    host.answer({ kind: "error", code: "refused", message: "not now" }, "paneAttach");
    await first.catch(() => undefined);
    host.answer(attachedWith("history", 5, 2), "paneAttach");
    await second;
    host.say(output(6, "six"));
    expect(screen.log).toEqual(["history", "six"]);
  });

  it("shows nothing more once its ending has begun", async () => {
    const { host, screen, session } = await attached();
    session.typed(text("a"));
    const detaching = session.detach();
    // The key is still on its way; the terminal is already gone.
    host.say(output(6, "six"));
    await settle();
    host.answer({ kind: "ok" }, "paneInput");
    await settle();
    host.answer({ kind: "ok" }, "paneDetach");
    await detaching;
    expect(screen.log).toEqual(["history"]);
    expect(host.asked.at(-1)).toEqual({ op: "paneDetach", pane_id: "p1", attach: 1 });
  });

  it("resyncs incrementally using since_seq without resetting when not truncated, and resets only when truncated", async () => {
    const { host, screen, session } = await attached();
    // Initial attach brought up to seq 5 ("history"); incremental resync asks since_seq: 5.
    const resync1 = session.resync();
    await settle();
    expect(host.asked.at(-1)).toEqual({ op: "paneAttach", pane_id: "p1", since_seq: 5 });
    host.answer(attachedWith(" delta", 9, 2), "paneAttach");
    await resync1;
    expect(screen.log).toEqual(["history", " delta"]);
    // Old showing (attach: 1) was detached cleanly.
    expect(host.asked.at(-1)).toEqual({ op: "paneDetach", pane_id: "p1", attach: 1 });

    // Truncated resync resets screen before writing full scrollback.
    const resync2 = session.resync();
    await settle();
    expect(host.asked.at(-1)).toEqual({ op: "paneAttach", pane_id: "p1", since_seq: 9 });
    host.answer(
      {
        kind: "paneAttached",
        pane: pane(50),
        replay_base64: b64("fresh"),
        replay_end_seq: 50,
        truncated: true,
        attach: 3,
        replay_chunked: false,
      },
      "paneAttach",
    );
    await resync2;
    expect(screen.log).toEqual(["history", " delta", "<reset>", "fresh"]);
  });
});

describe("what a pane writes", () => {
  it("is shown after its history, in order, each piece once, whatever arrives first", async () => {
    const host = new FakeHost();
    const screen = new Shown();
    const session = new PaneSession({ bridge: host, paneId: "p1", screen });
    const attaching = session.attach();
    // The pane writes while its history is on the way; the host's words arrive first.
    host.say(output(6, "six"));
    host.say(output(5, "five, in the history already"));
    host.say(output(7, "seven"));
    host.say(output(6, "six, said twice"));
    expect(screen.log).toEqual([]);
    host.answer(attachedWith("history", 5));
    await attaching;
    expect(screen.log).toEqual(["history", "six", "seven"]);
    host.say(output(7, "seven again"));
    host.say(output(8, "eight"));
    expect(screen.log).toEqual(["history", "six", "seven", "eight"]);
  });

  it("starts again from nothing when the host says some of it is gone", async () => {
    const { host, screen } = await attached();
    host.say({ event: "paneResync", pane_id: "p1", seq: 9, data_base64: b64("six to nine"), truncated: false });
    host.say({ event: "paneResync", pane_id: "p1", seq: 40, data_base64: b64("what is left"), truncated: true });
    host.say(output(41, "then on"));
    expect(screen.log).toEqual(["history", "six to nine", "<reset>", "what is left", "then on"]);
  });

  it("is not mixed with another pane's", async () => {
    const { host, screen } = await attached();
    host.say(output(6, "another pane's", "p2"));
    host.say({ event: "boardChanged", project: "demo", change: 1, listed: false });
    expect(screen.log).toEqual(["history"]);
  });

  it("is no longer listened for when the pane cannot be shown", async () => {
    const host = new FakeHost();
    const session = new PaneSession({ bridge: host, paneId: "p1", screen: new Shown() });
    const attaching = session.attach();
    host.answer({ kind: "error", code: "pane-not-found", message: "unknown pane p1" });
    await expect(attaching).rejects.toThrow("unknown pane p1");
    expect(host.listening()).toBe(0);
  });

  it("tells of its status and its end", async () => {
    const host = new FakeHost();
    const seen: string[] = [];
    const session = new PaneSession({
      bridge: host,
      paneId: "p1",
      screen: new Shown(),
      onStatus: (root) => seen.push(root ? root.state : "none"),
      onExited: (code) => seen.push(`ended ${code}`),
    });
    const attaching = session.attach();
    host.answer(attachedWith("history", 5));
    await attaching;
    host.say({
      event: "paneStatus",
      pane_id: "p1",
      root_status: { state: "working", kind: null, app: null, id: null, progress: null, msg: null },
      sub_statuses: [],
    });
    host.say({ event: "paneExited", pane_id: "p1", exit_code: 0 });
    expect(seen).toEqual(["none", "working", "ended 0"]);
  });
});

describe("what the person types", () => {
  it("goes in one piece for each key, in the order typed, however slowly the host answers", async () => {
    const { host, session } = await attached();
    session.typed(text("\x1b"));
    session.typed(text("O"));
    session.typed(text("K"));
    session.typed(text("\x1b[200~two\rlines\r\x1b[201~"));
    await settle();
    // Only the first is on its way: the next waits for its answer.
    expect(host.inputs()).toEqual(["\x1b"]);
    host.answer({ kind: "ok" });
    await settle();
    expect(host.inputs()).toEqual(["\x1b", "O"]);
    host.answer({ kind: "ok" });
    await settle();
    host.answer({ kind: "ok" });
    await settle();
    host.answer({ kind: "ok" });
    await session.sent();
    expect(host.inputs()).toEqual(["\x1b", "O", "K", "\x1b[200~two\rlines\r\x1b[201~"]);
  });

  it("is refused whole when it is too much at once, and never cut", async () => {
    const { host, session, notSent } = await attached();
    session.typed(new Uint8Array(MAX_INPUT_BYTES + 1));
    await session.sent();
    expect(host.inputs()).toEqual([]);
    expect(notSent).toHaveLength(1);
    session.typed(new Uint8Array(MAX_INPUT_BYTES).fill(97));
    await settle();
    expect(host.inputs()).toHaveLength(1);
  });

  it("sends input immediately once attached without any read-only gate", async () => {
    const { host, session } = await attached();
    session.typed(text("y"));
    await settle();
    expect(host.inputs()).toEqual(["y"]);
  });

  it("is given up behind a write that failed, and the person is told", async () => {
    const { host, session, notSent } = await attached();
    session.typed(text("a"));
    session.typed(text("b"));
    session.typed(text("c"));
    await settle();
    host.answer({ kind: "error", code: "write-failed", message: "the pane is closed" });
    await session.sent();
    expect(host.inputs()).toEqual(["a"]);
    expect(notSent).toEqual(["the terminal did not take what was typed: the pane is closed"]);
    // What is typed after that is tried afresh.
    session.typed(text("d"));
    await settle();
    expect(host.inputs()).toEqual(["a", "d"]);
  });

  it("says what is typed after a failure went in, so the failure is past; not before, and not for a write already on its way", async () => {
    const host = new FakeHost();
    const notSent: string[] = [];
    let sent = 0;
    const session = new PaneSession({
      bridge: host,
      paneId: "p1",
      screen: new Shown(),
      maxInFlight: 2,
      onNotSent: (why) => notSent.push(why),
      onSent: () => (sent += 1),
    });
    const attaching = session.attach();
    host.answer(attachedWith("history", 5));
    await attaching;

    session.typed(text("a"));
    await settle();
    host.answer({ kind: "ok" }, "paneInput");
    await session.sent();
    expect(sent).toBe(1);

    // Two on their way at once; the first fails: the second landing says nothing of it.
    session.typed(text("b"));
    session.typed(text("c"));
    await settle();
    host.answer({ kind: "error", code: "write-failed", message: "pane is already closed" }, "paneInput");
    await settle();
    host.answer({ kind: "ok" }, "paneInput");
    await session.sent();
    expect(notSent).toEqual(["the terminal did not take what was typed: pane is already closed"]);
    expect(sent).toBe(1);

    // Typed after the failure, and taken: the failure is past.
    session.typed(text("d"));
    await settle();
    host.answer({ kind: "ok" }, "paneInput");
    await session.sent();
    expect(host.inputs()).toEqual(["a", "b", "c", "d"]);
    expect(sent).toBe(2);
  });

  it("reports input delivery unknown when the host drops mid-flight without auto-retyping", async () => {
    const { host, session, notSent } = await attached();
    session.typed(text("a"));
    session.typed(text("b"));
    await settle();
    host.failOldest("no host");
    await session.sent();
    expect(host.inputs()).toEqual(["a"]);
    expect(notSent).toEqual(["Input delivery unknown (connection dropped): no host"]);
  });

  it("reassembles chunked paneReplayChunk frames in order and notifies on truncation", async () => {
    const host = new FakeHost();
    const screen = new Shown();
    let truncatedCount = 0;
    const session = new PaneSession({
      bridge: host,
      paneId: "p1",
      screen,
      onTruncated: () => {
        truncatedCount += 1;
      },
    });
    const attaching = session.attach();
    host.answer({
      kind: "paneAttached",
      pane: pane(12),
      replay_base64: "",
      replay_end_seq: 12,
      truncated: true,
      attach: 9,
      replay_chunked: true,
    });
    await attaching;
    // Live output arriving before final chunk is buffered until chunk replay completes.
    host.say(output(15, "END"));
    host.say({ event: "paneReplayChunk", pane_id: "p1", attach: 9, start_seq: 0, end_seq: 6, data_base64: b64("part1-"), done: false, truncated: false });
    host.say({ event: "paneReplayChunk", pane_id: "p1", attach: 9, start_seq: 6, end_seq: 12, data_base64: b64("part2-"), done: true, truncated: true });
    expect(screen.log.join("")).toBe("part1-part2-END");
    expect(truncatedCount).toBeGreaterThanOrEqual(1);
  });

  it("writes a chunked replay to the screen once, every byte in order, even a character cut between chunks", async () => {
    const host = new FakeHost();
    const screen = new Shown();
    const session = new PaneSession({ bridge: host, paneId: "p1", screen });
    const attaching = session.attach();
    host.answer({ kind: "paneAttached", pane: pane(11), replay_base64: "", replay_end_seq: 11, truncated: false, attach: 4, replay_chunked: true });
    await attaching;
    // "é" is two bytes; the host cuts the history between them.
    const history = text("one-two-é!");
    const pieces = [history.subarray(0, 4), history.subarray(4, 9), history.subarray(9)];
    let start = 0;
    pieces.forEach((piece, at) => {
      host.say({ event: "paneReplayChunk", pane_id: "p1", attach: 4, start_seq: start, end_seq: start + piece.length, data_base64: toBase64(piece), done: at === pieces.length - 1, truncated: false });
      start += piece.length;
    });
    expect(screen.log).toEqual(["one-two-é!"]);
    // What comes after is written after it, once.
    host.say(output(12, "+"));
    expect(screen.log).toEqual(["one-two-é!", "+"]);
  });

  it("writes a replay of one chunk as it came, and an empty one not at all", async () => {
    const host = new FakeHost();
    const screen = new Shown();
    const session = new PaneSession({ bridge: host, paneId: "p1", screen });
    const attaching = session.attach();
    host.answer({ kind: "paneAttached", pane: pane(4), replay_base64: "", replay_end_seq: 4, truncated: false, attach: 2, replay_chunked: true });
    await attaching;
    host.say({ event: "paneReplayChunk", pane_id: "p1", attach: 2, start_seq: 0, end_seq: 4, data_base64: b64("only"), done: true, truncated: false });
    expect(screen.log).toEqual(["only"]);

    const again = new Shown();
    const empty = new PaneSession({ bridge: host, paneId: "p1", screen: again });
    const reattaching = empty.attach();
    host.answer({ kind: "paneAttached", pane: pane(0), replay_base64: "", replay_end_seq: 0, truncated: false, attach: 3, replay_chunked: true });
    await reattaching;
    host.say({ event: "paneReplayChunk", pane_id: "p1", attach: 3, start_seq: 0, end_seq: 0, data_base64: "", done: true, truncated: false });
    expect(again.log).toEqual([]);
  });

  it("resumes incrementally when (hostId, bootId) match and resets cleanly when bootId rotates", async () => {
    const host = new FakeHost();
    const screen = new Shown();
    const session = new PaneSession({ bridge: host, paneId: "p1", screen, hostId: "h1", bootId: "b1" });
    const a1 = session.attach();
    host.answer(attachedWith("one", 3, 1));
    await a1;

    // Same host & boot -> incremental since_seq: 3.
    const r1 = session.resyncFor("h1", "b1");
    await settle();
    expect(host.asked.at(-1)).toEqual({ op: "paneAttach", pane_id: "p1", since_seq: 3 });
    host.answer(attachedWith(" two", 7, 2), "paneAttach");
    await r1;
    expect(screen.log).toEqual(["one", " two"]);

    // Rotated bootId -> full fresh attach with since_seq: null and reset.
    const r2 = session.resyncFor("h1", "b2");
    await settle();
    expect(host.asked.at(-1)).toEqual({ op: "paneAttach", pane_id: "p1", since_seq: null });
    host.answer(attachedWith("fresh", 2, 3), "paneAttach");
    await r2;
    expect(screen.log).toEqual(["one", " two", "<reset>", "fresh"]);
  });

  it("pipelines bounded ordered batches up to maxInFlight for WAN remote typing", async () => {
    const host = new FakeHost();
    const screen = new Shown();
    const session = new PaneSession({ bridge: host, paneId: "p1", screen, maxInFlight: 8 });
    const a = session.attach();
    host.answer(attachedWith("", 0, 1));
    await a;

    for (let i = 0; i < 10; i += 1) {
      session.typed(text(String(i)));
    }
    await settle();
    // Bounded at 8 concurrent in-flight writes while 2 remain queued in order.
    expect(host.inputs()).toEqual(["0", "1", "2", "3", "4", "5", "6", "7"]);
    host.answer({ kind: "ok" }, "paneInput");
    host.answer({ kind: "ok" }, "paneInput");
    await settle();
    expect(host.inputs()).toEqual(["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]);
    for (let i = 0; i < 8; i += 1) {
      host.answer({ kind: "ok" }, "paneInput");
    }
    await session.sent();
  });

  it("is not sent before the pane is shown, or after the showing has ended", async () => {
    const host = new FakeHost();
    const session = new PaneSession({ bridge: host, paneId: "p1", screen: new Shown() });
    session.typed(text("early"));
    const attaching = session.attach();
    host.answer(attachedWith("history", 5));
    await attaching;
    // A key pressed a moment before the terminal is closed was pressed: it goes first.
    session.typed(text("a"));
    const detaching = session.detach();
    session.typed(text("late"));
    await settle();
    host.answer({ kind: "ok" }, "paneInput");
    await settle();
    host.answer({ kind: "ok" }, "paneDetach");
    await detaching;
    await session.sent();
    expect(host.inputs()).toEqual(["a"]);
    expect(host.asked.map((request) => request.op)).toEqual(["paneAttach", "paneInput", "paneDetach"]);
    expect(host.listening()).toBe(0);
    host.say(output(6, "after"));
  });
});
