import { describe, expect, it } from "vitest";
import type { BoardView } from "../bindings/BoardView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { Bridge } from "../host/bridge";
import { BoardWatch } from "./boardWatch";

class FakeHost implements Bridge {
  asked: HostRequest[] = [];
  private waiting: Array<(reply: HostResponse) => void> = [];
  private listeners = new Set<(event: HostEvent) => void>();
  request(request: HostRequest): Promise<HostResponse> {
    this.asked.push(request);
    return new Promise((answer) => this.waiting.push(answer));
  }
  onEvent(listener: (event: HostEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
  changed(change: number, project = "demo"): void {
    for (const listener of this.listeners) listener({ event: "boardChanged", project, change, listed: false });
  }
  answer(reply: HostResponse): void {
    const answer = this.waiting.shift();
    if (!answer) throw new Error("nothing waits for an answer");
    answer(reply);
  }
  listening(): number {
    return this.listeners.size;
  }
}

const board = (change: number): BoardView => ({
  project: { slug: "demo", name: "demo", dir: "/demo", description: null, paused: false },
  members: [],
  tasks: [],
  unreadForYou: 0,
  defaultTeamDiffering: [],
  change,
});
const boardAsOf = (change: number): HostResponse => ({
  kind: "board",
  reply: { reply: "board", board: board(change) },
});
const settle = () => new Promise((done) => setTimeout(done, 0));

function watching() {
  const host = new FakeHost();
  const shown: number[] = [];
  const problems: string[] = [];
  const watch = new BoardWatch({
    bridge: host,
    project: "demo",
    onBoard: (view) => shown.push(view.change),
    onProblem: (why) => problems.push(why),
  });
  watch.start();
  return { host, shown, problems, watch };
}

describe("a board kept as the host has it", () => {
  it("is asked for once, and again for each change announced after the one it shows", async () => {
    const { host, shown } = watching();
    expect(host.asked).toHaveLength(1);
    host.answer(boardAsOf(3));
    await settle();
    expect(shown).toEqual([3]);

    // Announcements of what is on the screen already ask for nothing.
    host.changed(2);
    host.changed(3);
    expect(host.asked).toHaveLength(1);

    host.changed(4);
    expect(host.asked).toHaveLength(2);
    host.answer(boardAsOf(4));
    await settle();
    expect(shown).toEqual([3, 4]);
  });

  it("is never asked for twice at once, and asked again when a later change came meanwhile", async () => {
    const { host, shown } = watching();
    host.changed(5);
    host.changed(6);
    host.changed(7);
    expect(host.asked).toHaveLength(1);
    // The answer on its way was read before those changes: it is as of an older number.
    host.answer(boardAsOf(4));
    await settle();
    expect(host.asked).toHaveLength(2);
    host.answer(boardAsOf(7));
    await settle();
    expect(shown).toEqual([4, 7]);
    expect(host.asked).toHaveLength(2);
  });

  it("is not asked for again when the answer already holds what was announced", async () => {
    const { host, shown } = watching();
    host.changed(5);
    host.answer(boardAsOf(5));
    await settle();
    expect(shown).toEqual([5]);
    expect(host.asked).toHaveLength(1);
  });

  it("takes no notice of another project's changes", async () => {
    const { host } = watching();
    host.answer(boardAsOf(1));
    await settle();
    host.changed(9, "another");
    expect(host.asked).toHaveLength(1);
  });

  it("is asked for again when the window itself changed something", async () => {
    const { host, shown, watch } = watching();
    watch.refresh();
    expect(host.asked).toHaveLength(1);
    host.answer(boardAsOf(1));
    await settle();
    // Asked for while the first was on its way: asked again once it is back.
    expect(host.asked).toHaveLength(2);
    host.answer(boardAsOf(2));
    await settle();
    expect(shown).toEqual([1, 2]);
  });

  it("does not keep requesting a removed board for the same announcement", async () => {
    const { host, problems } = watching();
    host.answer(boardAsOf(1));
    await settle();
    host.changed(2);
    host.answer({ kind: "error", code: "refused", message: "no such project" });
    await settle();
    expect(problems).toEqual(["no such project"]);
    expect(host.asked).toHaveLength(2);
    host.changed(3);
    expect(host.asked).toHaveLength(3);
  });

  it("says when the board cannot be read, and stops when told to", async () => {
    const { host, shown, problems, watch } = watching();
    host.answer({ kind: "error", code: "refused", message: "demo is not a project here" });
    await settle();
    expect(problems).toEqual(["demo is not a project here"]);
    watch.stop();
    expect(host.listening()).toBe(0);
    host.changed(3);
    expect(host.asked).toHaveLength(1);
    expect(shown).toEqual([]);
  });
});
