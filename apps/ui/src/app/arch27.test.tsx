// @vitest-environment jsdom
// Targeted ARCH-27 regressions: TaskDrawer excludes backups and syncs selected member, and
// NewProjectDialog preserves sibling state across removals via stable client IDs.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
import { NewProjectDialog } from "./dialogs/NewProjectDialog";
import { TaskDrawer } from "./TaskDrawer";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

const member = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "worker",
  harness: "pi",
  model: null,
  effort: null,
  modelName: null,
  args: [],
  paneId: null,
  running: false,
  status: null,
  unread: 0,
  held: null,
  stopped: false,
  startedOn: null,
  restartsAtRest: false,
  isConsensusCoordinator: false,
  inConsensus: false,
  switchingTo: null,
  atRest: false,
  note: null,
  availability: { state: "available" as const },
  tier: over.role === "chief" || over.role === "counsel" ? null : "standard",
  terminals: [],
  ...over,
});

const backlogTask: TaskView = {
  id: "T-1",
  title: "Ship it",
  brief: "Build feature",
  state: "backlog",
  assignee: null,
  result: null,
  changedAtMs: 1,
  routed: null,
};

describe("ARCH-27 UI hardening", () => {
  it("includes every independent member in the TaskDrawer assignment picker and syncs selection when members change", async () => {
    const bridge: Bridge = { onEvent: () => () => undefined, request: async () => ({ kind: "ok" }) };
    const at = document.createElement("div");
    document.body.append(at);
    root = createRoot(at);
    const board1: BoardView = {
      project: { slug: "p", name: "p", dir: "/p", description: null, paused: false },
      members: [
        member("chief", { role: "chief" }),
        member("w1"),
        member("w1-backup", {}),
        member("w2"),
      ],
      tasks: [backlogTask],
      unreadForYou: 0,
      defaultTeamDiffering: [],
      change: 1,
    };
    await act(async () => {
      root?.render(<TaskDrawer bridge={bridge} board={board1} task={backlogTask} onClose={() => undefined} onChanged={() => undefined} />);
    });
    const select = () => at.querySelector<HTMLSelectElement>("select[aria-label='Give it to']");
    const options = () => [...(select()?.querySelectorAll("option") ?? [])].map((o) => o.value);
    expect(options()).toEqual(["w1", "w1-backup", "w2"]);
    expect(select()?.value).toBe("w1");

    // Removing w1 from board must sync selection cleanly to w2 instead of sticking on removed w1.
    const board2: BoardView = { ...board1, members: [member("chief", { role: "chief" }), member("w2")] };
    await act(async () => {
      root?.render(<TaskDrawer bridge={bridge} board={board2} task={backlogTask} onClose={() => undefined} onChanged={() => undefined} />);
    });
    expect(options()).toEqual(["w2"]);
    expect(select()?.value).toBe("w2");
  });

  it("uses stable keys in NewProjectDialog so removing the first worker preserves the second worker's inputs", async () => {
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req) => {
        if (req.op === "board" && req.call.call === "harnesses") {
          return {
            kind: "board",
            reply: {
              reply: "harnesses",
              harnesses: [
                { id: "pi", displayName: "Pi", installed: true, supportsMcp: false, canGenerateImages: false, canGenerateVideos: false },
                { id: "codex", displayName: "Codex", installed: true, supportsMcp: true, canGenerateImages: true, canGenerateVideos: false },
              ],
            },
          };
        }
        if (req.op === "board" && req.call.call === "models") {
          return {
            kind: "board",
            reply: {
              reply: "models",
              harness: req.call.harness,
              listing: {
                freshness: { state: "fresh" } as const,
                readAt: 1,
                how: "test",
                models: [{ id: "m1", label: "m1", default: true, efforts: [] }],
              },
              read: "tok-1",
            },
          };
        }
        return { kind: "ok" };
      },
    };
    const at = document.createElement("div");
    document.body.append(at);
    root = createRoot(at);
    await act(async () => {
      root?.render(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />);
    });
    const hireStd = at.querySelector<HTMLButtonElement>("button[aria-label='Hire standard worker']");
    const hireLight = at.querySelector<HTMLButtonElement>("button[aria-label='Hire light worker']");
    expect(hireStd).toBeTruthy();
    expect(hireLight).toBeTruthy();
    await act(async () => hireStd?.click());
    await act(async () => hireLight?.click());

    // Rename worker 2 to "second-custom" and remove worker 1.
    const nameInput2 = at.querySelector<HTMLInputElement>("input[aria-label='Name of worker 2']");
    expect(nameInput2).toBeTruthy();
    await act(async () => {
      if (nameInput2) {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(nameInput2, "second-custom");
        nameInput2.dispatchEvent(new Event("input", { bubbles: true }));
      }
    });
    const removeFirst = at.querySelector<HTMLButtonElement>("button[aria-label='Remove w1']");
    expect(removeFirst).toBeTruthy();
    await act(async () => removeFirst?.click());

    // Remaining worker keeps "second-custom" cleanly.
    const remaining = at.querySelector<HTMLInputElement>("input[aria-label='Name of worker 1']");
    expect(remaining?.value).toBe("second-custom");
  });
});
