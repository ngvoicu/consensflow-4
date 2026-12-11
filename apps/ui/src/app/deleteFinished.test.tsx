// @vitest-environment jsdom
// Deleting finished, checked, and cancelled tasks from the Finished column header and TaskDrawer.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostResponse } from "../bindings/HostResponse";
import type { KeptTask } from "../bindings/KeptTask";
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
import { type BoardActions, BoardPage, finishedTaskKeepReason } from "./Board";
import { TaskDrawer } from "./TaskDrawer";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const worker = (): MemberView => ({
  name: "w1",
  role: "worker",
  ownHands: false,
  tier: "standard",
  backupOf: null,
  harness: "codex",
  model: "small",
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
  terminals: [],
});

const task = (id: string, state: TaskView["state"], extra: Partial<TaskView> = {}): TaskView => ({
  id,
  title: `Task ${id}`,
  brief: `Brief for ${id}`,
  state,
  assignee: "w1",
  result: null,
  changedAtMs: 1,
  checked: null,
  routed: null,
  ...extra,
});

const makeBoard = (tasks: TaskView[], paused = false): BoardView => ({
  project: { slug: "p", name: "Proj", dir: "/p", description: null, paused },
  members: [worker()],
  tasks,
  unreadForYou: 0,
  change: 1,
});

function makeHost(replyDeleted: string[] = [], replyKept: KeptTask[] = [], refuses: string | null = null) {
  const calls: BoardCall[] = [];
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: async (request): Promise<HostResponse> => {
      if (request.op !== "board") {
        return { kind: "ok" };
      }
      calls.push(request.call);
      if (refuses) {
        return { kind: "error", code: "refused", message: refuses };
      }
      if (request.call.call === "tasksDeleteFinished" || request.call.call === "taskDelete") {
        return { kind: "board", reply: { reply: "tasksDeleted", deleted: replyDeleted, kept: replyKept } };
      }
      return { kind: "ok" };
    },
  };
  return { calls, bridge };
}

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

function mount(element: React.ReactElement): HTMLElement {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  act(() => root?.render(element));
  return page;
}

describe("finishedTaskKeepReason", () => {
  // Mirrors the host's keep rule: a finished task stays while any continuation of it is unfinished.
  it.each(["backlog", "lined", "queued", "working", "waiting", "done", "reopened"] as const)(
    "keeps a finished ancestor while its continuation is %s",
    (state) => {
      const ancestor = task("T-1", "finished");
      expect(finishedTaskKeepReason(ancestor, [ancestor, task("T-2", state, { continueFrom: "T-1" })])).toBe(
        "pending continuation by T-2",
      );
    },
  );

  it.each(["finished", "checked", "cancelled"] as const)("lets a finished ancestor go once its continuation is %s", (state) => {
    const ancestor = task("T-1", "finished");
    expect(finishedTaskKeepReason(ancestor, [ancestor, task("T-2", state, { continueFrom: "T-1" })])).toBeNull();
  });
});

describe("deleting finished tasks from the board header", () => {
  it("hides the header trash button when there are no finished tasks", () => {
    const { bridge } = makeHost();
    const actions: BoardActions = {
      shown: [],
      onShowTerminal: () => undefined,
      onHideTerminal: () => undefined,
      onOpenTask: () => undefined,
      onOpenStack: () => undefined,
      onInbox: () => undefined,
      onChanged: () => undefined,
    };
    const page = mount(<BoardPage bridge={bridge} board={makeBoard([task("T-1", "working"), task("T-2", "done")])} actions={actions} />);
    expect(page.querySelector(".kanban thead .delete-finished")).toBeNull();
  });

  it("confirms and deletes finished tasks while listing kept ones (even while paused)", async () => {
    const kept: KeptTask[] = [
      { id: "T-3", why: "needed by unfinished T-4" },
      { id: "T-5", why: "pending continuation by T-6" },
    ];
    const { calls, bridge } = makeHost(["T-1", "T-2"], kept);
    let changed = 0;
    let said = "";
    const actions: BoardActions = {
      shown: [],
      onShowTerminal: () => undefined,
      onHideTerminal: () => undefined,
      onOpenTask: () => undefined,
      onOpenStack: () => undefined,
      onInbox: () => undefined,
      onChanged: () => (changed += 1),
      onSaid: (words) => (said = words),
    };
    const b = makeBoard(
      [
        task("T-1", "finished"),
        task("T-2", "checked"),
        task("T-3", "cancelled"),
        task("T-4", "backlog", { needs: ["T-3"] }),
        task("T-5", "finished"),
        task("T-6", "queued", { continueFrom: "T-5" }),
      ],
      true,
    );
    const page = mount(<BoardPage bridge={bridge} board={b} actions={actions} />);
    const btn = page.querySelector<HTMLButtonElement>('th[data-state="finished"] button.delete-finished');
    expect(btn).not.toBeNull();
    expect(btn?.getAttribute("aria-label")).toBe("Delete finished tasks");
    expect(page.querySelector('th[data-state="finished"]')?.textContent?.trim()).toBe("Finished");

    act(() => btn?.click());
    const dialog = page.querySelector("dialog");
    expect(dialog?.textContent).toContain("2 finished tasks");
    expect(dialog?.textContent).toContain("You won't be able to inspect deleted tasks with task_show or continue from their IDs with after.");
    expect(dialog?.textContent).toContain("Project files on disk and archived conversation history will not be touched.");
    expect(dialog?.textContent).toContain("T-3 — needed by unfinished T-4");
    expect(dialog?.textContent).toContain("T-5 — pending continuation by T-6");

    const confirmBtn = dialog?.querySelector<HTMLButtonElement>(".danger-button");
    expect(confirmBtn?.textContent).toBe("Delete finished");
    await act(async () => confirmBtn?.click());

    expect(calls).toEqual([{ call: "tasksDeleteFinished" }]);
    expect(changed).toBe(1);
    expect(said).toBe("Deleted 2 finished tasks. Kept 2 still referenced by unfinished tasks.");
    expect(page.querySelector("dialog")).toBeNull();
  });

  it("omits the delete button when every finished task must be kept", () => {
    const { bridge } = makeHost();
    const actions: BoardActions = {
      shown: [],
      onShowTerminal: () => undefined,
      onHideTerminal: () => undefined,
      onOpenTask: () => undefined,
      onOpenStack: () => undefined,
      onInbox: () => undefined,
      onChanged: () => undefined,
    };
    const b = makeBoard([task("T-1", "cancelled"), task("T-2", "backlog", { needs: ["T-1"] })]);
    const page = mount(<BoardPage bridge={bridge} board={b} actions={actions} />);
    act(() => page.querySelector<HTMLButtonElement>("button.delete-finished")?.click());
    const dialog = page.querySelector("dialog");
    expect(dialog?.textContent).toContain("None of the 1 finished task can be deleted yet");
    expect(dialog?.querySelector(".danger-button")).toBeNull();
  });
});

describe("deleting a single finished task from TaskDrawer", () => {
  it("hides Delete task for unfinished tasks and confirms before calling taskDelete on terminal tasks", async () => {
    const active = task("T-1", "done");
    const activePage = mount(
      <TaskDrawer bridge={makeHost().bridge} board={makeBoard([active])} task={active} onClose={() => undefined} onChanged={() => undefined} />,
    );
    expect(activePage.querySelector('[data-delete]')).toBeNull();
    act(() => root?.unmount());

    const done = task("T-7", "cancelled");
    const { calls, bridge } = makeHost(["T-7"]);
    let closed = 0;
    let changed = 0;
    let said = "";
    const page = mount(
      <TaskDrawer
        bridge={bridge}
        board={makeBoard([done])}
        task={done}
        onSaid={(words) => (said = words)}
        onClose={() => (closed += 1)}
        onChanged={() => (changed += 1)}
      />,
    );
    const deleteBtn = page.querySelector<HTMLButtonElement>('[data-delete="ready"] .danger-button');
    expect(deleteBtn?.textContent).toBe("Delete task");
    act(() => deleteBtn?.click());

    const hint = page.querySelector('[data-delete="confirm"] .drawer-hint');
    expect(hint?.textContent).toContain("You won't be able to inspect T-7 with task_show or continue it with after.");
    expect(hint?.textContent).toContain("Files on disk and conversation history stay untouched.");
    const confirmBtn = page.querySelector<HTMLButtonElement>('[data-delete="confirm"] .danger-button');
    expect(confirmBtn?.textContent).toBe("Confirm delete");
    await act(async () => confirmBtn?.click());

    // The drawer also reads its task's page of the board's log for its message thread; that read changes nothing.
    expect(calls.filter((one) => one.call !== "logPage")).toEqual([{ call: "taskDelete", task_id: "T-7" }]);
    expect(said).toBe("Deleted T-7.");
    expect(closed).toBe(1);
    expect(changed).toBe(1);
  });

  it("disables Delete task and states why when the task is still referenced", () => {
    const keptTask = task("T-9", "finished");
    const b = makeBoard([keptTask, task("T-10", "lined", { continueFrom: "T-9" })]);
    const page = mount(
      <TaskDrawer bridge={makeHost().bridge} board={b} task={keptTask} onClose={() => undefined} onChanged={() => undefined} />,
    );
    const deleteBtn = page.querySelector<HTMLButtonElement>('[data-delete="ready"] .danger-button');
    expect(deleteBtn?.disabled).toBe(true);
    expect(page.querySelector('[data-delete="ready"] .drawer-hint')?.textContent).toContain("pending continuation by T-10");
  });
});
