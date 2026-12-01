import { describe, expect, it } from "vitest";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { ProjectView } from "../bindings/ProjectView";
import type { Bridge } from "../host/bridge";
import { ProjectsWatch } from "./projectsWatch";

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
  changed(project: string, change = 1, listed = false): void {
    for (const listener of this.listeners) listener({ event: "boardChanged", project, change, listed });
  }
  answer(projects: ProjectView[]): void {
    const answer = this.waiting.shift();
    if (!answer) throw new Error("nothing waits for an answer");
    answer({ kind: "board", reply: { reply: "projects", projects } });
  }
  refuse(message: string): void {
    this.waiting.shift()?.({ kind: "error", code: "x", message });
  }
  listening(): number {
    return this.listeners.size;
  }
}

const project = (slug: string): ProjectView => ({ slug, name: slug, dir: `/${slug}`, description: null, paused: false, approvals: false });
const settle = () => new Promise((done) => setTimeout(done, 0));

function watching() {
  const host = new FakeHost();
  const lists: string[][] = [];
  const problems: string[] = [];
  const watch = new ProjectsWatch({ bridge: host, onProjects: (list) => lists.push(list.map((one) => one.slug)), onProblem: (why) => problems.push(why) });
  watch.start();
  return { host, lists, problems, watch };
}

describe("the projects the window lists", () => {
  it("are asked for once, and shown", async () => {
    const { host, lists } = watching();
    expect(host.asked).toHaveLength(1);
    host.answer([project("demo")]);
    await settle();
    expect(lists).toEqual([["demo"]]);
  });

  it("are asked for again when a board is announced that the window does not list", async () => {
    // The person ran `cf4 project add` with the window open and no project yet: the window
    // itself says to do that.
    const { host, lists } = watching();
    host.answer([]);
    await settle();
    host.changed("demo");
    expect(host.asked).toHaveLength(2);
    host.answer([project("demo")]);
    await settle();
    expect(lists).toEqual([[], ["demo"]]);
  });

  it("are asked for again when the host says the list changed: a project renamed or described", async () => {
    // Renamed from the command line with the window open: the project is one the window
    // lists, and its name on the screen would stay the old one.
    const { host, lists } = watching();
    host.answer([project("demo")]);
    await settle();
    host.changed("demo", 2, true);
    expect(host.asked).toHaveLength(2);
    host.answer([{ ...project("demo"), name: "The demo", description: "said of it" }]);
    await settle();
    expect(lists).toHaveLength(2);
  });

  it("are not asked for again over a change of a project the window lists", async () => {
    const { host } = watching();
    host.answer([project("demo")]);
    await settle();
    host.changed("demo", 2);
    host.changed("demo", 3);
    expect(host.asked).toHaveLength(1);
  });

  it("are asked for once more, not twice at once, when a board is announced while they are being read", async () => {
    const { host, lists } = watching();
    host.changed("demo");
    host.changed("other");
    expect(host.asked).toHaveLength(1);
    host.answer([]);
    await settle();
    // What was announced meanwhile may be newer than what came back.
    expect(host.asked).toHaveLength(2);
    host.answer([project("demo"), project("other")]);
    await settle();
    expect(lists.at(-1)).toEqual(["demo", "other"]);
    expect(host.asked).toHaveLength(2);
  });

  it("say why when they cannot be read, and are asked for again when asked to", async () => {
    const { host, lists, problems, watch } = watching();
    host.refuse("the store is locked");
    await settle();
    expect(problems).toEqual(["the store is locked"]);
    watch.refresh();
    host.answer([project("demo")]);
    await settle();
    expect(lists).toEqual([["demo"]]);
  });

  it("are no longer followed once stopped", async () => {
    const { host, lists, watch } = watching();
    watch.stop();
    expect(host.listening()).toBe(0);
    host.answer([project("demo")]);
    await settle();
    expect(lists).toEqual([]);
  });
});
