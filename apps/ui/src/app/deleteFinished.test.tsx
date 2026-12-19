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
  tier: "standard",
  availability: { state: "available" as const },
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
  atRest: false,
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

  // TO-03: a finished or checked task that came out short of a success holds what needs it, as a
  // cancelled one does. Deleting it would drop the need, and its dependent would start.
  const SHORT = [
    ["finished", "partial"],
    ["finished", "blocked"],
    ["checked", "partial"],
    ["checked", "blocked"],
  ] as const;

  it.each(SHORT)("keeps a %s task that came out %s while unfinished tasks need it, named in their order", (state, outcome) => {
    const held = task("T-1", state, { outcome });
    const all = [held, task("T-10", "lined", { needs: ["T-1"] }), task("T-2", "backlog", { needs: ["T-1", "T-1"] }), task("T-3", "finished", { needs: ["T-1"] })];
    expect(finishedTaskKeepReason(held, all)).toBe("needed by unfinished T-2, T-10");
  });

  it.each(["backlog", "lined", "queued", "working", "waiting", "done", "reopened"] as const)("keeps a blocked prerequisite while its dependent is %s", (state) => {
    const held = task("T-1", "finished", { outcome: "blocked" });
    expect(finishedTaskKeepReason(held, [held, task("T-2", state, { needs: ["T-1"] })])).toBe("needed by unfinished T-2");
  });

  it.each(SHORT)("lets a %s task that came out %s go once its dependent is over, or no longer needs it", (state, outcome) => {
    const held = task("T-1", state, { outcome });
    for (const over of ["finished", "checked", "cancelled"] as const) {
      expect(finishedTaskKeepReason(held, [held, task("T-2", over, { needs: ["T-1"] })])).toBeNull();
    }
    // Its needs were edited: to another task, or to none.
    expect(finishedTaskKeepReason(held, [held, task("T-2", "lined", { needs: ["T-5"] })])).toBeNull();
    expect(finishedTaskKeepReason(held, [held, task("T-2", "lined")])).toBeNull();
  });

  it.each([
    ["finished", "success"],
    ["finished", undefined],
    ["checked", "success"],
    ["checked", undefined],
  ] as const)("lets a %s prerequisite go while an unfinished task needs it, when its outcome is %s", (state, outcome) => {
    const met = task("T-1", state, outcome ? { outcome } : {});
    expect(finishedTaskKeepReason(met, [met, task("T-2", "lined", { needs: ["T-1"] })])).toBeNull();
  });

  it("says the need before the continuation where both keep a task, as the host does", () => {
    const held = task("T-1", "checked", { outcome: "partial" });
    expect(finishedTaskKeepReason(held, [held, task("T-2", "lined", { needs: ["T-1"], continueFrom: "T-1" })])).toBe("needed by unfinished T-2");
    // Not needed, it is kept by its continuation alone, as any finished task is.
    expect(finishedTaskKeepReason(held, [held, task("T-2", "lined", { continueFrom: "T-1" })])).toBe("pending continuation by T-2");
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

  it("previews partial and blocked prerequisites as kept, each with the host's reason, and deletes the rest (TO-03)", () => {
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
    const b = makeBoard([
      task("T-1", "finished", { outcome: "partial" }),
      task("T-2", "checked", { outcome: "blocked" }),
      task("T-3", "finished", { outcome: "success" }),
      task("T-4", "checked"),
      // Blocked, and needed by nothing unfinished: deletable as any finished task.
      task("T-5", "finished", { outcome: "blocked" }),
      task("T-6", "lined", { needs: ["T-1", "T-3", "T-4"] }),
      task("T-7", "working", { needs: ["T-1", "T-2"] }),
      task("T-8", "finished", { needs: ["T-5"] }),
    ]);
    const page = mount(<BoardPage bridge={bridge} board={b} actions={actions} />);
    act(() => page.querySelector<HTMLButtonElement>("button.delete-finished")?.click());
    const dialog = page.querySelector("dialog");
    expect(dialog?.textContent).toContain("Delete 4 finished tasks from the board?");
    expect(dialog?.textContent).toContain("Kept on the board (2):");
    expect([...(dialog?.querySelectorAll(".dialog-kept li") ?? [])].map((item) => item.textContent)).toEqual([
      "T-1 — needed by unfinished T-6, T-7",
      "T-2 — needed by unfinished T-7",
    ]);
    expect(dialog?.querySelector(".danger-button")?.textContent).toBe("Delete finished");
  });

  it.each(["partial", "blocked"] as const)("omits the delete button when the one finished task came out %s and is still needed", (outcome) => {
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
    const b = makeBoard([task("T-1", "finished", { outcome }), task("T-2", "backlog", { needs: ["T-1"] })]);
    const page = mount(<BoardPage bridge={bridge} board={b} actions={actions} />);
    act(() => page.querySelector<HTMLButtonElement>("button.delete-finished")?.click());
    const dialog = page.querySelector("dialog");
    expect(dialog?.textContent).toContain("None of the 1 finished task can be deleted yet");
    expect(dialog?.querySelector(".dialog-kept li")?.textContent).toBe("T-1 — needed by unfinished T-2");
    expect(dialog?.querySelector(".danger-button")).toBeNull();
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

  it.each([
    ["finished", "partial"],
    ["checked", "blocked"],
  ] as const)("disables Delete task on a %s task that came out %s while an unfinished task needs it (TO-03)", (state, outcome) => {
    const keptTask = task("T-9", state, { outcome });
    const b = makeBoard([keptTask, task("T-10", "lined", { needs: ["T-9"] })]);
    const page = mount(
      <TaskDrawer bridge={makeHost().bridge} board={b} task={keptTask} onClose={() => undefined} onChanged={() => undefined} />,
    );
    expect(page.querySelector<HTMLButtonElement>('[data-delete="ready"] .danger-button')?.disabled).toBe(true);
    expect(page.querySelector('[data-delete="ready"] .drawer-hint')?.textContent).toBe("Cannot delete yet: needed by unfinished T-10.");
  });

  it.each(["success", undefined] as const)("offers Delete task on a finished prerequisite still needed, when its outcome is %s", (outcome) => {
    const free = task("T-9", "finished", outcome ? { outcome } : {});
    const b = makeBoard([free, task("T-10", "lined", { needs: ["T-9"] })]);
    const page = mount(
      <TaskDrawer bridge={makeHost().bridge} board={b} task={free} onClose={() => undefined} onChanged={() => undefined} />,
    );
    expect(page.querySelector<HTMLButtonElement>('[data-delete="ready"] .danger-button')?.disabled).toBe(false);
    expect(page.querySelector('[data-delete="ready"] .drawer-hint')).toBeNull();
  });
});
