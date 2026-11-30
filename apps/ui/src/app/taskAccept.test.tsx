// @vitest-environment jsdom
// Accept in a task's drawer: it merges the changes that are on the screen, and names them.
// The drawer is drawn for real here and its buttons pressed, against a host that answers as
// the real one does: which work is accepted is decided in the window, by what it shows.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostResponse } from "../bindings/HostResponse";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
import { TaskDrawer } from "./TaskDrawer";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const A = "a".repeat(40);
const B = "b".repeat(40);

const done: TaskView = {
  id: "T-3",
  title: "task 3",
  brief: "brief 3",
  state: "done",
  assignee: "w1",
  result: "done it",
  copy: { taskId: "T-3", path: "/home/copies/p/T-3", branch: "cf4/T-3", baseCommit: "abc", carriedPaths: [], uncopiedMainChanges: [], gitName: "T-3" },
};
const board = (change: number): BoardView => ({ project: { slug: "p", name: "p", dir: "/p", description: null, paused: false }, seats: [], tasks: [done], unreadForYou: 0, change });

/** A host with one task's work in it: it shows the work as it is, and merges only the work it is named. */
function host(work: string) {
  const state = { work, calls: [] as BoardCall[], unreadable: false };
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: async (request): Promise<HostResponse> => {
      if (request.op !== "board") {
        return { kind: "ok" };
      }
      state.calls.push(request.call);
      if (request.call.call === "taskDiff") {
        if (state.unreadable) {
          return { kind: "error", code: "refused", message: "T-3's files are being changed right now: look again in a moment" };
        }
        const diff = { taskId: "T-3", branch: "cf4/T-3", baseCommit: "abc", files: [{ path: "note.txt", kind: "added" as const }], patch: `+++ b/note.txt\n+work ${state.work[0]}`, notes: [], conflicts: [], withheld: false };
        return { kind: "board", reply: { reply: "diff", diff, shown: state.work } };
      }
      if (request.call.call === "taskAccept") {
        if (request.call.shown !== state.work) {
          return { kind: "error", code: "refused", message: "The name you gave is not the name of what accepting T-3 would do now. Nothing was merged." };
        }
        return { kind: "board", reply: { reply: "accept", outcome: { status: "merged", merged_commit: "0123456789abcdef", committed_leftovers: true, nothing_landed: false }, copy: { reason: "removed", branch_left: null }, task: { ...done, state: "finished", copy: null } } };
      }
      return { kind: "ok" };
    },
  };
  const of = (call: BoardCall["call"]) => state.calls.filter((one) => one.call === call);
  return { state, bridge, of };
}

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

/** The drawer, drawn; `again` draws it as the board changed. */
async function drawer(bridge: Bridge) {
  const at = document.createElement("div");
  document.body.append(at);
  root = createRoot(at);
  let change = 1;
  const draw = () => act(async () => root?.render(<TaskDrawer bridge={bridge} board={board(change)} task={done} onClose={() => undefined} onChanged={() => undefined} />));
  await draw();
  const text = (selector: string) => (at.querySelector(selector)?.textContent ?? "").replace(/\s+/g, " ").trim();
  const button = (name: string) => [...at.querySelectorAll("button")].find((one) => one.textContent?.trim() === name);
  const press = (name: string) =>
    act(async () => {
      const one = button(name);
      if (!one) {
        throw new Error(`no button "${name}": ${at.textContent}`);
      }
      one.click();
    });
  return {
    at,
    text,
    button,
    press,
    again: () => {
      change += 1;
      return draw();
    },
    fold: (open: boolean) =>
      act(async () => {
        const changes = at.querySelector<HTMLDetailsElement>("details[data-section='changes']");
        if (changes) {
          changes.open = open;
          changes.dispatchEvent(new Event("toggle"));
        }
      }),
  };
}

const ACCEPT = "Accept: merge it into the project";
const LOOKED = "I have looked at them";

describe("accept in a task's drawer", () => {
  it("names the work whose changes are on the screen, and its looks are the window's own", async () => {
    const { bridge, of } = host(A);
    const page = await drawer(bridge);
    expect(page.text(".patch")).toContain("+work a");
    await page.press(ACCEPT);
    expect(of("taskAccept")).toEqual([{ call: "taskAccept", task_id: "T-3", shown: A }]);
    expect(page.text(".drawer-said")).toContain("T-3 is merged into the project");
    // The host writes nothing down for the person from what the window read.
    expect(of("taskDiff").length).toBeGreaterThan(0);
    expect(of("taskDiff").every((call) => call.call === "taskDiff" && call.kept_by_caller)).toBe(true);
  });

  it("does not accept work that took the place of what was open until the person has looked", async () => {
    const { state, bridge, of } = host(A);
    const page = await drawer(bridge);
    // The work changes, and the board with it: the window reads the changes again.
    state.work = B;
    await page.again();
    expect(page.text(".patch")).toContain("+work b");
    expect(page.button(ACCEPT)).toBeUndefined();
    expect(page.text("[data-accept='moved']")).toContain("Its changes were changed while you had them open");
    expect(of("taskAccept")).toEqual([]);
    // Read again unchanged, it is still to be looked at.
    await page.again();
    expect(page.button(ACCEPT)).toBeUndefined();

    await page.press(LOOKED);
    await page.press(ACCEPT);
    expect(of("taskAccept")).toEqual([{ call: "taskAccept", task_id: "T-3", shown: B }]);
    expect(page.text(".drawer-said")).toContain("T-3 is merged into the project");
  });

  it("reads the changes again when the board refuses, and nothing is merged on that press", async () => {
    const { state, bridge, of } = host(A);
    const page = await drawer(bridge);
    // The work changes and the board says nothing of it: the window still shows the old.
    state.work = B;
    const read = of("taskDiff").length;
    await page.press(ACCEPT);
    expect(of("taskAccept")).toEqual([{ call: "taskAccept", task_id: "T-3", shown: A }]);
    expect(page.text(".problem")).toContain("not the name of what accepting T-3 would do now");
    expect(page.text(".drawer-said")).toBe("");
    // The changes were read again, are how the work is now, and wait to be looked at.
    expect(of("taskDiff").length).toBeGreaterThan(read);
    expect(page.text(".patch")).toContain("+work b");
    expect(page.button(ACCEPT)).toBeUndefined();
    await page.press(LOOKED);
    await page.press(ACCEPT);
    expect(of("taskAccept").at(-1)).toEqual({ call: "taskAccept", task_id: "T-3", shown: B });
  });

  it("does not accept work that comes after a reading that failed, in place of what was open", async () => {
    const { state, bridge, of } = host(A);
    const page = await drawer(bridge);
    // The work is being changed: one reading fails, and the next brings other work.
    state.unreadable = true;
    await page.again();
    expect(page.at.querySelector(".patch")).toBeNull();
    expect(page.text(".problem")).toContain("look again in a moment");
    state.unreadable = false;
    state.work = B;
    await page.again();
    expect(page.text(".patch")).toContain("+work b");
    expect(page.button(ACCEPT)).toBeUndefined();
    expect(of("taskAccept")).toEqual([]);
    await page.press(LOOKED);
    await page.press(ACCEPT);
    expect(of("taskAccept")).toEqual([{ call: "taskAccept", task_id: "T-3", shown: B }]);
  });

  it("lays the changes open and asks nothing of the board while none are on the screen", async () => {
    const { bridge, of } = host(A);
    const page = await drawer(bridge);
    await page.fold(false);
    expect(page.at.querySelector(".patch")).toBeNull();
    await page.press(ACCEPT);
    expect(of("taskAccept")).toEqual([]);
    expect(page.text(".problem")).toContain("Look at its changes first");
    // They are open again, and what is on the screen is accepted with the next press.
    expect(page.text(".patch")).toContain("+work a");
    await page.press(ACCEPT);
    expect(of("taskAccept")).toEqual([{ call: "taskAccept", task_id: "T-3", shown: A }]);
  });
});
