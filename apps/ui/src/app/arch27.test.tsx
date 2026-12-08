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
  switchingTo: null,
  note: null,
  ownHands: false,
  backupOf: null,
  tier: over.role === "chief" || over.role === "lead" ? null : "standard",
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
  checked: null,
  routed: null,
};

describe("ARCH-27 UI hardening", () => {
  it("excludes backup members from TaskDrawer assignment picker and syncs selection when members change", async () => {
    const bridge: Bridge = { onEvent: () => () => undefined, request: async () => ({ kind: "ok" }) };
    const at = document.createElement("div");
    document.body.append(at);
    root = createRoot(at);
    const board1: BoardView = {
      project: { slug: "p", name: "p", dir: "/p", description: null, paused: false },
      members: [
        member("chief", { role: "chief" }),
        member("w1"),
        member("w1-backup", { backupOf: "w1" }),
        member("w2"),
      ],
      tasks: [backlogTask],
      unreadForYou: 0,
      change: 1,
    };
    await act(async () => {
      root?.render(<TaskDrawer bridge={bridge} board={board1} task={backlogTask} onClose={() => undefined} onChanged={() => undefined} />);
    });
    const select = () => at.querySelector<HTMLSelectElement>("select[aria-label='Give it to']");
    const options = () => [...(select()?.querySelectorAll("option") ?? [])].map((o) => o.value);
    expect(options()).toEqual(["w1", "w2"]);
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
                { id: "pi", displayName: "Pi", installed: true, canGenerateImages: false, supportsMcp: false },
                { id: "codex", displayName: "Codex", installed: true, canGenerateImages: true, supportsMcp: true },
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
    const pickHarness = async (label: string, value: string) => {
      const sel = at.querySelector<HTMLSelectElement>(`select[aria-label='${label}']`)!;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set?.call(sel, value);
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      });
    };
    const clickSave = async () => {
      const saveBtn = [...at.querySelectorAll<HTMLButtonElement>(".slot-open-row button")].find((b) => b.textContent === "Save")!;
      await act(async () => saveBtn.click());
    };

    // Save first worker (w1).
    await act(async () => hireStd?.click());
    await pickHarness("Harness for worker 1", "pi");
    await clickSave();

    // Hire second worker, rename to "second-custom", and save.
    await act(async () => hireLight?.click());
    const nameInput2 = at.querySelector<HTMLInputElement>("input[aria-label='Name of worker 2']");
    expect(nameInput2).toBeTruthy();
    await act(async () => {
      if (nameInput2) {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(nameInput2, "second-custom");
        nameInput2.dispatchEvent(new Event("input", { bubbles: true }));
      }
    });
    await pickHarness("Harness for worker 2", "pi");
    await clickSave();

    // Remove first worker via its card Fire button; second worker keeps "second-custom" cleanly.
    const fireFirst = at.querySelector<HTMLButtonElement>("button[aria-label='Fire w1']")!;
    await act(async () => fireFirst.click());
    const editSecond = at.querySelector<HTMLButtonElement>("button[aria-label='Edit second-custom']")!;
    await act(async () => editSecond.click());
    const remaining = at.querySelector<HTMLInputElement>("input[aria-label='Name of worker 1']");
    expect(remaining?.value).toBe("second-custom");
  });
});
