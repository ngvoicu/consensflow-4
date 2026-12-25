// @vitest-environment jsdom
// The acts on projects, one at a time on each (`useProjectActs`): what a project's card and the
// line over its board both go by, so that neither asks for what is already under way.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardReply } from "../bindings/BoardReply";
import type { HostResponse } from "../bindings/HostResponse";
import type { ProjectView } from "../bindings/ProjectView";
import type { Bridge } from "../host/bridge";
import { type ProjectActs, runParentAct, useProjectActs } from "./projectActs";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const project: ProjectView = { slug: "p", name: "p", dir: "/p", description: null, paused: true };

/** A host whose answers wait to be given, each by its call and project: the first asked of a kind is the first answered. */
function host() {
  const asked: string[] = [];
  const waiting: { key: string; answer: (answer: HostResponse) => void }[] = [];
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: (request) => {
      const key = request.op === "board" ? `${request.call.call} ${request.project}` : request.op;
      asked.push(key);
      return new Promise((answer) => waiting.push({ key, answer }));
    },
  };
  const answer = (key: string, response: HostResponse) =>
    act(async () => waiting.splice(waiting.findIndex((one) => one.key === key), 1)[0]?.answer(response));
  return {
    bridge,
    asked,
    says: (key: string, reply: BoardReply) => answer(key, { kind: "board", reply }),
    refuses: (key: string, message: string) => answer(key, { kind: "error", code: "refused", message }),
  };
}

let root: Root | null = null;
let acts: ProjectActs;
function Window({ bridge, scope, canArchive, canArchiveNow }: { bridge: Bridge; scope: string; canArchive?: boolean; canArchiveNow?: () => boolean }) {
  acts = useProjectActs(bridge, scope, canArchive, canArchiveNow);
  return null;
}
/** Draws the window, or draws it again: on the host `scope`, another machine's where it changes. */
function drawn(bridge: Bridge, canArchive?: boolean, canArchiveNow?: () => boolean, scope = "local:1:h1") {
  root ??= createRoot(document.createElement("div"));
  act(() => root?.render(<Window bridge={bridge} scope={scope} {...(canArchive === undefined ? {} : { canArchive })} {...(canArchiveNow ? { canArchiveNow } : {})} />));
}
/** A press: what it was told at once, and the window drawn again after it. */
function run(...press: Parameters<ProjectActs["run"]>) {
  let asked: ReturnType<ProjectActs["run"]> = null;
  act(() => {
    asked = acts.run(...press);
  });
  return asked as ReturnType<ProjectActs["run"]>;
}
const pending = () => [...acts.pending].map(([slug, doing]) => `${slug} ${doing}`);

afterEach(() => {
  act(() => root?.unmount());
  root = null;
});

describe("the acts on projects, one at a time on each", () => {
  it("asks nothing of a project that has an act under way, and leaves other projects their own", async () => {
    const at = host();
    drawn(at.bridge, true);
    const archiveA = run("a", "archive");
    expect(archiveA).not.toBeNull();
    // A second act on the same project, even another one, even before the window is drawn again.
    expect(acts.run("a", "resume")).toBeNull();
    expect(run("a", "archive")).toBeNull();
    const archiveB = run("b", "archive");
    expect(archiveB).not.toBeNull();
    expect(at.asked).toEqual(["projectArchive a", "projectArchive b"]);
    expect(pending()).toEqual(["a archive", "b archive"]);
    // The later one answers first: only its own project is free again.
    await at.says("projectArchive b", { reply: "projectArchived", project: { ...project, slug: "b", archived: true } });
    expect(await archiveB).toEqual({ ok: true, words: null });
    expect(pending()).toEqual(["a archive"]);
    expect(run("a", "resume")).toBeNull();
    expect(run("b", "restore")).not.toBeNull();
    expect(pending()).toEqual(["a archive", "b restore"]);
    await at.refuses("projectArchive a", "a is active; close it first before archiving (cf4 project close)");
    expect(await archiveA).toEqual({ ok: false, words: "a is active; close it first before archiving (cf4 project close)" });
    expect(pending()).toEqual(["b restore"]);
    // Free again, it is asked.
    expect(run("a", "resume")).not.toBeNull();
    expect(at.asked).toEqual(["projectArchive a", "projectArchive b", "projectRestore b", "projectResume a"]);
  });

  it("holds nothing of one host on another, and gives a late answer of the host it left to no one", async () => {
    const at = host();
    const archived: BoardReply = { reply: "projectArchived", project: { ...project, slug: "common", archived: true } };
    drawn(at.bridge, true);
    const onLocal = run("common", "archive");
    expect(pending()).toEqual(["common archive"]);
    // The window goes to another machine, with a project of the same slug: nothing is under way there.
    drawn(at.bridge, true, undefined, "far:2:h1");
    expect(pending()).toEqual([]);
    // Its own act on that slug is asked, and is its own.
    const onFar = run("common", "archive");
    expect(onFar).not.toBeNull();
    expect(pending()).toEqual(["common archive"]);
    expect(at.asked).toEqual(["projectArchive common", "projectArchive common"]);
    // The host it left answers at last: no result for anyone, and what is under way here stays so.
    await at.says("projectArchive common", archived);
    expect(await onLocal).toBeNull();
    expect(pending()).toEqual(["common archive"]);
    expect(run("common", "resume")).toBeNull();
    // This host's own answer is its own.
    await at.says("projectArchive common", archived);
    expect(await onFar).toEqual({ ok: true, words: null });
    expect(pending()).toEqual([]);
    // A refusal that comes late is no more said than a success.
    const closing = run("common", "close");
    drawn(at.bridge, true, undefined, "local:3:h1");
    await at.refuses("projectClose common", "the host is gone");
    expect(await closing).toBeNull();
    expect(pending()).toEqual([]);
  });

  it("gives no one an answer that comes after the window said it was leaving, before it is drawn anywhere else", async () => {
    const at = host();
    drawn(at.bridge, true);
    const before = run("common", "archive");
    act(() => acts.leave());
    // Still the same host by its name here: it is the leaving that counts.
    expect(pending()).toEqual([]);
    const after = run("common", "close");
    expect(after).not.toBeNull();
    await at.refuses("projectArchive common", "the connection to the host was lost");
    expect(await before).toBeNull();
    expect(pending()).toEqual(["common close"]);
    await at.says("projectClose common", { reply: "projectClosed", project, ended: [], all_ended: true });
    expect(await after).toEqual({ ok: true, words: null });
    expect(pending()).toEqual([]);
  });

  it("asks a host to archive or restore only where it says, at the press, that it can", async () => {
    const at = host();
    let can = true;
    drawn(at.bridge, true, () => can);
    expect(acts.canArchive).toBe(true);
    can = false;
    for (const act of ["archive", "restore"] as const) {
      expect(await run("p", act)).toEqual({ ok: false, words: "This host does not support archiving projects. Nothing was sent." });
    }
    // Nothing was sent, and nothing left under way; Close and Resume need no such word.
    expect(at.asked).toEqual([]);
    expect(pending()).toEqual([]);
    expect(run("p", "close")).not.toBeNull();
    expect(at.asked).toEqual(["projectClose p"]);
  });

  it("knows of no host that archives where it is drawn without its window", async () => {
    const at = host();
    drawn(at.bridge);
    expect(acts.canArchive).toBe(false);
    expect((await run("p", "restore"))?.ok).toBe(false);
    expect(run("p", "resume")).not.toBeNull();
    expect(at.asked).toEqual(["projectResume p"]);
  });

  it("says what the host did not finish, and nothing of what it did", async () => {
    const at = host();
    drawn(at.bridge, true);
    const closed = run("p", "close");
    await at.says("projectClose p", { reply: "projectClosed", project, ended: ["w1"], all_ended: false });
    expect(await closed).toEqual({ ok: true, words: "Closed, and something a terminal started could not be ended: look at that team member's line." });
    const resumed = run("p", "resume");
    await at.says("projectResume p", { reply: "projectResumed", project, started: [], not_started: [{ member: "w2", why: "its copy's folder is not a folder" }, { member: "w3", why: "held" }] });
    expect(await resumed).toEqual({ ok: true, words: "Not started: @w2 (its copy's folder is not a folder); @w3 (held)" });
    const again = run("p", "close");
    await at.says("projectClose p", { reply: "projectClosed", project, ended: [], all_ended: true });
    expect(await again).toEqual({ ok: true, words: null });
  });

  it("runs sequential parent loops one thread at a time, stopping on first error with partial progress", async () => {
    const at = host();
    drawn(at.bridge, true);
    let loop!: ReturnType<typeof runParentAct>;
    act(() => {
      loop = runParentAct(
        acts,
        [
          { slug: "t1", label: "Main" },
          { slug: "t2", label: "Docs" },
          { slug: "t3", label: "Billing" },
        ],
        "close",
      );
    });
    // Only the first thread is in flight until it settles.
    expect(at.asked).toEqual(["projectClose t1"]);
    expect(pending()).toEqual(["t1 close"]);
    await at.says("projectClose t1", { reply: "projectClosed", project: { ...project, slug: "t1" }, ended: [], all_ended: true });
    expect(at.asked).toEqual(["projectClose t1", "projectClose t2"]);
    await at.says("projectClose t2", { reply: "projectClosed", project: { ...project, slug: "t2" }, ended: [], all_ended: true });
    expect(at.asked).toEqual(["projectClose t1", "projectClose t2", "projectClose t3"]);
    await at.refuses("projectClose t3", "permission denied");
    expect(await loop).toEqual({
      succeeded: ["t1", "t2"],
      words: "Closed 2 of 3 threads. Billing was not closed: permission denied",
      leftHost: false,
    });
    expect(pending()).toEqual([]);
  });

  it("aborts a sequential parent loop silently if the host changes mid-loop", async () => {
    const at = host();
    drawn(at.bridge, true);
    let loop!: ReturnType<typeof runParentAct>;
    act(() => {
      loop = runParentAct(
        acts,
        [
          { slug: "t1", label: "Main" },
          { slug: "t2", label: "Billing" },
        ],
        "archive",
      );
    });
    expect(at.asked).toEqual(["projectArchive t1"]);
    drawn(at.bridge, true, undefined, "far:2:h2");
    await at.says("projectArchive t1", { reply: "projectArchived", project: { ...project, slug: "t1", archived: true } });
    expect(await loop).toEqual({ succeeded: [], words: null, leftHost: true });
    expect(at.asked).toEqual(["projectArchive t1"]);
  });
});
