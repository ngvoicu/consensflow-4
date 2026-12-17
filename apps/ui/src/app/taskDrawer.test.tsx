// @vitest-environment jsdom
// A task's drawer as a task view and a conversation: its Show terminal and History, its Cancel
// task asked in place, its discussion in context, its thread's long messages folded, its
// Markdown, its width, and the local time its thread is told in.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { Coverage } from "../bindings/Coverage";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { TaskView } from "../bindings/TaskView";
import type { TerminalView } from "../bindings/TerminalView";
import type { Bridge } from "../host/bridge";
import type { Link } from "../host/link";
import { App } from "./App";
import { formatLocalTime, UNKNOWN_TIME } from "./boardMessages";
import { dayWords, FOLD_CHARS, isLongMessage, TaskDrawer } from "./TaskDrawer";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const BASE = Date.UTC(2026, 11, 9, 14, 0);
const LONG = Array.from({ length: 30 }, (_, n) => `Line ${n + 1} of what was found, with enough words to wrap.`).join("\n");

const member = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "worker",
  harness: "codex",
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
  atRest: false,
  note: null,
  backupOf: null,
  tier: over.role === "chief" || over.role === "lead" ? null : "standard",
  terminals: [],
  ...over,
});
const terminal = (task: string | null, running = true) => ({ task, paneId: `pane-${task ?? "own"}`, running, status: null, held: null });

const task = (id: string, state: TaskView["state"] = "working", over: Partial<TaskView> = {}): TaskView => ({
  id,
  title: `Title of ${id}`,
  brief: `Brief for ${id}`,
  state,
  assignee: "w1",
  result: null,
  // No time of its own: a card here tells no age (`taskAge.test.tsx` has those).
  changedAtMs: 0,
  checked: null,
  routed: null,
  ...over,
});

const msg = (n: number, over: Partial<MessageView> = {}): MessageView => ({
  id: `m-${n}`,
  from: "chief",
  fromRole: "chief",
  to: "w1",
  taskId: "T-1",
  kind: "note",
  body: `body ${n}`,
  replyTo: null,
  createdAtMs: BASE + n * 60_000,
  ...over,
});

const THREAD: MessageView[] = [
  msg(1, { kind: "task", body: "Build the parser" }),
  msg(2, { kind: "result", from: "w1", fromRole: "worker", to: "chief", body: LONG }),
  msg(3, { kind: "answer", body: "Short and **clear**: use `pnpm`, see [the docs](https://example.com/docs).", replyTo: "m-2" }),
];

const makeBoard = (tasks: TaskView[], members: MemberView[] = [member("chief", { role: "chief" }), member("w1")], change = 1): BoardView => ({
  project: { slug: "p", name: "Proj", dir: "/p", description: null, paused: false },
  members,
  tasks,
  unreadForYou: 0,
  change,
});

/** The board's answer to a cancel: the task, and what it says was cancelled with it. */
const cancelled = (of: TaskView, more: { cascaded?: string[]; already_cancelled?: boolean } = {}): HostResponse => ({ kind: "board", reply: { reply: "taskCancelled", task: of, ...more } });

function makeHost(log: MessageView[] = THREAD, onCancel?: () => HostResponse | Promise<HostResponse>) {
  const calls: BoardCall[] = [];
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: (request): Promise<HostResponse> => {
      if (request.op !== "board") return Promise.resolve({ kind: "ok" });
      calls.push(request.call);
      if (request.call.call === "taskCancel" && onCancel) return Promise.resolve(onCancel());
      if (request.call.call === "logPage") {
        const taskId = request.call.task_id;
        return Promise.resolve({ kind: "board", reply: { reply: "logPage", messages: log.filter((one) => one.taskId === taskId), has_more: false } });
      }
      if (request.call.call === "history") {
        return Promise.resolve({ kind: "board", reply: { reply: "history", items: [], earlier: null } as never });
      }
      return Promise.resolve({ kind: "ok" });
    },
  };
  // The drawer also reads its task's page of the board's log for its thread; that read changes nothing.
  return { bridge, calls, logCalls: () => calls.filter((one) => one.call === "logPage").length, asked: () => calls.filter((one) => one.call !== "logPage") };
}

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  globalThis.localStorage?.clear();
});

function mount(element: React.ReactElement): HTMLElement {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  act(() => root?.render(element));
  return page;
}
const settle = async () => {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
};
const button = (scope: ParentNode, words: string) => [...scope.querySelectorAll<HTMLButtonElement>("button")].find((one) => one.textContent?.trim() === words);
const drawerBody = (scope: ParentNode) => scope.querySelector<HTMLElement>(".drawer-body")!;
const sections = (scope: ParentNode) => [...drawerBody(scope).children].map((section) => section.getAttribute("data-section"));
const messageIds = (scope: ParentNode) => [...scope.querySelectorAll(".thread-message")].map((message) => message.getAttribute("data-id"));
const press = (target: Element | null | undefined, key: string) => {
  act(() => {
    target?.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
  });
};

describe("waiting for an answer", () => {
  it.each(["card", "stack"])("refreshes the open %s and task details from board changes", async (view) => {
    const waiting = task("T-2", "waiting");
    const queued = { ...waiting, answerQueued: true };
    const working = task("T-2", "working");
    const other = task("T-1", "waiting", { answerQueued: true });
    const extra = view === "stack" ? [task("T-3", "waiting"), task("T-4", "waiting")] : [];
    const first = { ...terminal(other.id), status: { state: "working", msg: "other task" } } as const;
    const second = { ...terminal(waiting.id), status: { state: "done", msg: "private details" } } as const;
    const team = (own: TerminalView | null, stopped = false) => [
      member("w2", { running: true, status: { state: "idle" } }),
      member("w1", { running: true, stopped, status: first.status, terminals: own ? [first, own] : [first] }),
    ];
    let board = makeBoard([other, waiting, ...extra], team(second));
    const host = makeHost([]);
    const connected = { kind: "connected", hostVersion: "test", since: 1 } as const;
    const listeners = new Set<(event: HostEvent) => void>();
    const link: Link = {
      state: () => connected,
      onState: () => () => undefined,
      onEvent: (fn) => {
        listeners.add(fn);
        return () => listeners.delete(fn);
      },
      request: async (request) => {
        if (request.op === "board" && request.call.call === "projectList") return { kind: "board", reply: { reply: "projects", projects: [board.project] } };
        if (request.op === "board" && request.call.call === "show") return { kind: "board", reply: { reply: "board", board } };
        return host.bridge.request(request);
      },
    };
    const refresh = async (target: TaskView, own: TerminalView | null, stopped = false) => {
      board = makeBoard([other, target, ...extra], team(own, stopped), board.change + 1);
      await act(async () => {
        for (const fn of listeners) fn({ event: "boardChanged", project: "p", change: board.change, listed: false });
      });
    };
    const page = mount(<App link={link} />);
    await settle();
    if (view === "stack") await act(async () => page.querySelector<HTMLButtonElement>(".stack")!.click());
    const scope = page.querySelector(view === "stack" ? ".stack-cards" : ".kanban")!;
    const card = (id: string) => [...scope.querySelectorAll<HTMLButtonElement>(".card")].find((one) => one.querySelector(".card-number")?.textContent === id)!;
    if (view === "card") await act(async () => card(waiting.id).click());
    const drawer = page.querySelector(".drawer");
    const check = (label: string, otherLabel = "Answer queued · Working") => {
      expect(scope.isConnected).toBe(true);
      expect(card(other.id).querySelector(".card-mark")?.textContent).toBe(otherLabel);
      expect(card(waiting.id).dataset.state).toBe("waiting");
      expect(card(waiting.id).textContent).toBe(`${waiting.id}${waiting.title}${label}`);
      if (view === "card") {
        expect(drawer!.isConnected).toBe(true);
        expect(drawer!.querySelector(".drawer-meta")?.textContent).toBe(`${label} · assigned to @w1 (Codex)`);
      }
    };
    check("Waiting for answer");
    await refresh(queued, second);
    check("Answer queued · Idle");
    await refresh(queued, { ...second, status: first.status });
    check("Answer queued · Working");
    await refresh(queued, second, true);
    check("Answer queued", "Answer queued");
    for (const own of [
      null,
      { ...second, running: false },
      { ...second, status: null },
      { ...second, status: { state: "error" } },
      { ...second, status: { state: "blocked" } },
      // Simulate a state outside this client's ProgramState union.
      { ...second, status: { state: "unknown" as never } },
    ] as const) {
      await refresh(queued, own);
      check("Answer queued");
    }
    expect(page.querySelectorAll(".row-terminal-now")[1]?.textContent).toBe("No status");
    await refresh(working, second);
    expect(card(working.id).dataset.state).toBe("working");
    expect(card(working.id).querySelector(".card-mark")).toBeNull();
    expect(page.querySelector("td[data-state='working'] .card-number")?.textContent).toBe(working.id);
    if (view === "stack") await act(async () => card(other.id).click());
    expect(page.querySelector(".drawer-meta")?.textContent).toBe(
      view === "stack" ? "Answer queued · Working · assigned to @w1 (Codex)" : "Working · assigned to @w1 (Codex)",
    );
    expect(host.asked()).toEqual([]);
  });
});

describe("a task's outcome in the drawer (TO-03)", () => {
  const meta = (one: TaskView, tasks: TaskView[] = [one]) => {
    const page = mount(<TaskDrawer bridge={makeHost([]).bridge} board={makeBoard(tasks)} task={one} onClose={() => undefined} onChanged={() => undefined} />);
    return page.querySelector(".drawer-meta")!;
  };

  it.each([
    ["finished", "partial", "Finished Outcome: Partial · assigned to @w1 (Codex)"],
    ["checked", "blocked", "Checked by Chief Outcome: Blocked · assigned to @w1 (Codex)"],
    ["done", "blocked", "Done Outcome: Blocked · assigned to @w1 (Codex)"],
  ] as const)("badges a %s task that came out %s beside its state", (state, outcome, words) => {
    const line = meta(task("T-1", state, { outcome }));
    expect(line.textContent).toBe(words);
    expect(line.querySelector(".outcome-badge")?.getAttribute("data-outcome")).toBe(outcome);
  });

  it.each([
    ["finished", "success", "Finished · assigned to @w1 (Codex)"],
    ["finished", undefined, "Finished · assigned to @w1 (Codex)"],
    ["checked", "success", "Checked by Chief · assigned to @w1 (Codex)"],
    ["done", undefined, "Done · assigned to @w1 (Codex)"],
  ] as const)("says nothing more of a %s task whose outcome is %s", (state, outcome, words) => {
    const line = meta(task("T-1", state, outcome ? { outcome } : {}));
    expect(line.textContent).toBe(words);
    expect(line.querySelector(".outcome-badge")).toBeNull();
  });

  describe("a route the ledger keeps as Advisor", () => {
    const ARCHITECT = member("ar1", { role: "architect" });
    const TEAM = [member("chief", { role: "chief" }), member("w1"), ARCHITECT];
    const PROJECTED = { role: "architect", storedRole: "advisor", tier: "standard", asked: null } as const;
    const LEGACY = { role: "advisor", tier: "standard", asked: null } as const;
    const metaOf = (one: TaskView) => {
      const page = mount(<TaskDrawer bridge={makeHost([]).bridge} board={makeBoard([one], TEAM)} task={one} onClose={() => undefined} onChanged={() => undefined} />);
      return page.querySelector<HTMLElement>(".drawer-meta")!;
    };

    it.each([
      ["projected onto architect, held by a member hired as architect", task("T-4", "working", { assignee: "ar1", routed: PROJECTED }), "Working · assigned to @ar1 (Codex) · routed as advisor"],
      ["projected onto architect, in line with nobody", task("T-4", "lined", { assignee: null, routed: PROJECTED }), "Queued for standard architect · unassigned · routed as advisor"],
      ["still the legacy word, held by a member hired as architect", task("T-4", "working", { assignee: "ar1", routed: LEGACY }), "Working · assigned to @ar1 (Codex) · routed as advisor"],
      ["still the legacy word, in line with nobody", task("T-4", "lined", { assignee: null, routed: LEGACY }), "Queued for standard architect · unassigned · routed as advisor"],
    ])("is said beside who has the task: %s", (_, one, words) => {
      const line = metaOf(one);
      expect(line.textContent).toBe(words);
      // Read and never pressed: the one label, with what it means for a tip.
      const origin = line.querySelectorAll<HTMLElement>(".drawer-route-origin");
      expect([...origin].map((label) => [label.tagName, label.textContent, label.title])).toEqual([
        ["SPAN", "routed as advisor", "Routed to the Advisor role before the Architect and Advisor roles became one. It is an Architect / Advisor task."],
      ]);
    });

    it.each([
      ["an architect route of its own", task("T-4", "lined", { assignee: null, routed: { role: "architect", tier: "standard", asked: null } }), "Queued for standard architect · unassigned"],
      ["an architect route, held", task("T-4", "working", { assignee: "ar1", routed: { role: "architect", tier: "standard", asked: null } }), "Working · assigned to @ar1 (Codex)"],
      ["another role's route", task("T-4", "working", { routed: { role: "worker", tier: "standard", asked: null } }), "Working · assigned to @w1 (Codex)"],
      ["no route", task("T-4", "working"), "Working · assigned to @w1 (Codex)"],
    ])("is not said of %s", (_, one, words) => {
      const line = metaOf(one);
      expect(line.textContent).toBe(words);
      expect(line.querySelector(".drawer-route-origin")).toBeNull();
    });
  });

  it("says a task held by the Architect / Advisor rules conflict is held, with the way to Global rules, and nothing once it is given out", () => {
    const held = task("T-4", "lined", { assignee: null, routed: { role: "architect", tier: "standard", asked: null }, slotWait: { reason: "rulesConflict" } });
    let opened = 0;
    const page = mount(
      <TaskDrawer bridge={makeHost([]).bridge} board={makeBoard([held])} task={held} onOpenGlobalRules={() => (opened += 1)} onClose={() => undefined} onChanged={() => undefined} />,
    );
    const line = page.querySelector<HTMLElement>(".drawer-held[data-wait='rulesConflict']")!;
    expect(line.textContent).toBe(
      "Held in line: the Architect / Advisor global rules on this host conflict. Choose which to keep in Settings → Global rules, and this task is given out. Open Global rules",
    );
    // The one press takes the person to where it is resolved.
    act(() => button(line, "Open Global rules")?.click());
    expect(opened).toBe(1);
    act(() => root?.unmount());

    // Where nothing can open Settings, the words stand without a press.
    const plain = mount(<TaskDrawer bridge={makeHost([]).bridge} board={makeBoard([held])} task={held} onClose={() => undefined} onChanged={() => undefined} />);
    expect(plain.querySelector(".drawer-held")?.textContent).toBe(
      "Held in line: the Architect / Advisor global rules on this host conflict. Choose which to keep in Settings → Global rules, and this task is given out.",
    );
    expect(plain.querySelector(".drawer-held button")).toBeNull();
    act(() => root?.unmount());

    // Given out, or waiting for another reason, the drawer says nothing of it.
    for (const other of [{ ...held, state: "working" as const, assignee: "w1" }, { ...held, slotWait: { reason: "empty" as const } }]) {
      const quiet = mount(<TaskDrawer bridge={makeHost([]).bridge} board={makeBoard([other])} task={other} onClose={() => undefined} onChanged={() => undefined} />);
      expect(quiet.querySelector(".drawer-held")).toBeNull();
      act(() => root?.unmount());
    }
  });

  it("says which needs hold a task before dispatch, as the host named them, and nothing once it is over", () => {
    const prerequisites = [task("T-1", "finished", { outcome: "partial" }), task("T-2", "checked", { outcome: "blocked" }), task("T-3", "cancelled")];
    const lined = task("T-4", "lined", {
      needs: ["T-1", "T-2", "T-3"],
      outcomeNeeds: [{ id: "T-1", outcome: "partial" }, { id: "T-2", outcome: "blocked" }],
      cancelledNeeds: ["T-3"],
    });
    const page = mount(<TaskDrawer bridge={makeHost([]).bridge} board={makeBoard([...prerequisites, lined])} task={lined} onClose={() => undefined} onChanged={() => undefined} />);
    expect(page.querySelector(".drawer-held")?.textContent).toBe(
      "Cannot start while it needs T-3 (cancelled), T-1 (partial), T-2 (blocked): edit its needs with cf4 task edit T-4 --needs, or cancel it.",
    );
    act(() => root?.unmount());

    const plain = task("T-4", "lined", { needs: ["T-5"] });
    expect(mount(<TaskDrawer bridge={makeHost([]).bridge} board={makeBoard([plain])} task={plain} onClose={() => undefined} onChanged={() => undefined} />).querySelector(".drawer-held")).toBeNull();
    act(() => root?.unmount());

    const over: TaskView = { ...lined, state: "cancelled" };
    expect(mount(<TaskDrawer bridge={makeHost([]).bridge} board={makeBoard([over])} task={over} onClose={() => undefined} onChanged={() => undefined} />).querySelector(".drawer-held")).toBeNull();
  });

  it.each(["partial", "blocked"] as const)(
    "omits the pre-dispatch hold line once a dependent is already working after its lead feature is lowered to %s",
    (outcome) => {
      const feature = task("T-1", "checked", { assignee: "lead1", outcome });
      const team = [member("chief", { role: "chief" }), member("lead1", { role: "lead" }), member("w1")];
      for (const state of ["queued", "working", "waiting", "done", "reopened"] as const) {
        const dependent = task("T-2", state, {
          needs: ["T-1"],
          // Even if outcomeNeeds/cancelledNeeds were populated on a post-dispatch task, the drawer stays quiet.
          outcomeNeeds: [{ id: "T-1", outcome }],
          cancelledNeeds: ["T-9"],
        });
        const page = mount(
          <TaskDrawer bridge={makeHost([]).bridge} board={makeBoard([feature, dependent], team)} task={dependent} onClose={() => undefined} onChanged={() => undefined} />,
        );
        expect(page.querySelector(".drawer-held"), state).toBeNull();
        expect(page.textContent, state).not.toContain("Cannot start while it needs");
        act(() => root?.unmount());
      }
      // The lowered prerequisite itself still cannot be deleted while the working dependent is unfinished.
      const working = task("T-2", "working", { needs: ["T-1"] });
      const prereqPage = mount(
        <TaskDrawer bridge={makeHost([]).bridge} board={makeBoard([feature, working], team)} task={feature} onClose={() => undefined} onChanged={() => undefined} />,
      );
      expect(prereqPage.querySelector<HTMLButtonElement>('[data-delete="ready"] .danger-button')?.disabled).toBe(true);
      expect(prereqPage.querySelector('[data-delete="ready"] .drawer-hint')?.textContent).toBe("Cannot delete yet: needed by unfinished T-2.");
    },
  );

  it("reads a partial or blocked prerequisite as unmet, and lists what it holds under Blocks", () => {
    const partial = task("T-1", "finished", { outcome: "partial" });
    const blocked = task("T-2", "checked", { outcome: "blocked" });
    const well = task("T-3", "finished", { outcome: "success" });
    const dependent = task("T-4", "lined", { needs: ["T-1", "T-2", "T-3"] });
    const board = makeBoard([partial, blocked, well, dependent]);
    const relations = (one: TaskView) => {
      const page = mount(<TaskDrawer bridge={makeHost([]).bridge} board={board} task={one} onClose={() => undefined} onChanged={() => undefined} />);
      const links = drawerBody(page).querySelector("[data-section='relations']")!;
      const read = {
        labels: [...links.querySelectorAll("dt")].map((label) => label.textContent),
        states: [...links.querySelectorAll(".relation-state")].map((state) => [state.textContent, state.getAttribute("data-outcome")]),
      };
      act(() => root?.unmount());
      return read;
    };
    expect(relations(dependent)).toEqual({
      labels: ["Needs"],
      states: [["finished · partial · unmet", "partial"], ["checked · blocked · unmet", "blocked"], ["finished · satisfied", null]],
    });
    expect(relations(partial).labels).toEqual(["Blocks"]);
    expect(relations(blocked).labels).toEqual(["Blocks"]);
    expect(relations(well).labels).toEqual(["Needed by"]);
  });
});

describe("linked tasks in the drawer", () => {
  it("shows each prerequisite's state, open dependents, continuation and parent, and opens known tasks by ID", async () => {
    const one = task("T-8", "lined", { needs: ["T-1", "T-2", "T-3", "T-4", "T-5", "T-99"], continueFrom: "T-6", parentFeatureId: "T-7" });
    const needs = [one.id];
    const board = makeBoard([
      one, task("T-1"), task("T-2", "done"), task("T-3", "finished"), task("T-4", "checked"), task("T-5", "cancelled"),
      task("T-6", "finished"), task("T-7"), task("T-9", "lined", { needs }), task("T-10", "waiting", { needs }),
      task("T-11", "finished", { needs }), task("T-12", "checked", { needs }), task("T-13", "cancelled", { needs }),
    ]);
    const host = makeHost();
    const opened: string[] = [];
    const page = mount(
      <TaskDrawer bridge={host.bridge} board={board} task={one} onOpenTask={(id) => opened.push(id)} onClose={() => undefined} onChanged={() => undefined} />,
    );
    await settle();
    const links = drawerBody(page).querySelector("[data-section='relations']")!;
    expect([...links.querySelectorAll("dt")].map((label) => label.textContent)).toEqual(["Needs", "Blocks", "Continues", "Part of"]);
    const rows = [...links.querySelectorAll("dd")];
    expect(rows.map((row) => row.querySelector(".board-message-task")?.textContent)).toEqual([
      "T-1", "T-2", "T-3", "T-4", "T-5", "T-99", "T-9", "T-10", "T-6", "T-7",
    ]);
    expect(rows.slice(0, 6).map((row) => row.querySelector(".relation-state")?.textContent)).toEqual([
      "working · unmet", "done · unmet", "finished · satisfied", "checked · satisfied", "cancelled · unmet", "not on board · unmet",
    ]);
    expect(button(links, "T-99")).toBeUndefined();
    const targets = ["T-1", "T-2", "T-3", "T-4", "T-5", "T-9", "T-10", "T-6", "T-7"];
    for (const id of targets) {
      const link = button(links, id)!;
      expect(link.type).toBe("button");
      expect(link.closest("dd")?.textContent).toContain(`Title of ${id}`);
      act(() => link.click());
    }
    expect(opened).toEqual(targets);
    expect(host.asked()).toEqual([]);
  });

  it.each([
    ["finished", "working", "Needed by"],
    ["checked", "working", "Needed by"],
    ["done", "lined", "Blocks"],
    ["cancelled", "lined", "Blocks"],
  ] as const)("opens a %s prerequisite from a %s task and links back under %s", async (state, dependentState, label) => {
    const board = makeBoard([task("T-1", state), task("T-2", dependentState, { needs: ["T-1"] })]);
    const host = makeHost();
    const connected = { kind: "connected", hostVersion: "test", since: 1 } as const;
    const link: Link = {
      ...host.bridge,
      state: () => connected,
      onState: () => () => undefined,
      request: async (request) => {
        if (request.op === "board" && request.call.call === "projectList") return { kind: "board", reply: { reply: "projects", projects: [board.project] } };
        if (request.op === "board" && request.call.call === "show") return { kind: "board", reply: { reply: "board", board } };
        return host.bridge.request(request);
      },
    };
    const page = mount(<App link={link} />);
    await settle();
    await act(async () => page.querySelector<HTMLButtonElement>(`.card[data-state='${dependentState}']`)!.click());
    await act(async () => button(drawerBody(page), "T-1")!.click());
    const drawer = page.querySelector(".drawer")!;
    expect(drawer.getAttribute("aria-label")).toBe("Task T-1");
    expect(drawer.getAttribute("data-state")).toBe(state);
    expect(document.activeElement).toBe(drawer);
    expect(drawer.querySelector(".drawer-relations dt")?.textContent).toBe(label);
    await act(async () => button(drawer, "T-2")!.click());
    expect(page.querySelector(".drawer")?.getAttribute("aria-label")).toBe("Task T-2");
    expect(host.asked()).toEqual([]);
  });

  it("keeps details readable without navigation and removes the block when no relations remain", () => {
    const host = makeHost();
    const drawer = (one: TaskView) => (
      <TaskDrawer bridge={host.bridge} board={makeBoard([one, task("T-2")])} task={one} onClose={() => undefined} onChanged={() => undefined} />
    );
    const page = mount(drawer(task("T-1", "lined", { needs: ["T-2"] })));
    expect(page.querySelector("[data-section='relations']")?.textContent).toContain("Title of T-2");
    expect(button(page, "T-2")).toBeUndefined();
    act(() => root?.render(drawer(task("T-1"))));
    expect(page.querySelector("[data-section='relations']")).toBeNull();
  });
});

describe("Show terminal in a task's drawer", () => {
  it("shows a worker's own terminal for the task, and gets out of its way", () => {
    const shown: Array<[string, string | null]> = [];
    let closed = 0;
    const w1 = member("w1", { running: true, terminals: [terminal("T-1")] });
    const page = mount(
      <TaskDrawer bridge={makeHost().bridge} board={makeBoard([task("T-1")], [w1])} task={task("T-1")} onShowTerminal={(name, id) => shown.push([name, id])} onClose={() => (closed += 1)} onChanged={() => undefined} />,
    );
    act(() => button(page, "Show terminal")?.click());
    expect(shown).toEqual([["w1", "T-1"]]);
    expect(closed).toBe(1);
  });

  it("shows a lead's own terminal for its feature, running or not, as the board's row does", () => {
    for (const running of [true, false]) {
      const shown: Array<[string, string | null]> = [];
      let closed = 0;
      const lead = member("lead1", { role: "lead", running, terminals: [terminal(null, running)] });
      const feature = task("T-3", "working", { assignee: "lead1" });
      const page = mount(
        <TaskDrawer bridge={makeHost().bridge} board={makeBoard([feature], [member("chief", { role: "chief" }), lead])} task={feature} onShowTerminal={(name, id) => shown.push([name, id])} onClose={() => (closed += 1)} onChanged={() => undefined} />,
      );
      act(() => button(page, "Show terminal")?.click());
      expect(shown, `running: ${running}`).toEqual([["lead1", null]]);
      expect(closed).toBe(1);
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
  });

  it("is not offered with nobody holding the task, for a worker with no terminal for it, for a lead's backup, or with no dock", () => {
    const show = () => undefined;
    const unassigned = task("T-1", "backlog", { assignee: null });
    const cases: Array<[string, React.ReactElement]> = [
      ["unassigned", <TaskDrawer bridge={makeHost().bridge} board={makeBoard([unassigned])} task={unassigned} onShowTerminal={show} onClose={show} onChanged={show} />],
      [
        "another task's terminal",
        <TaskDrawer bridge={makeHost().bridge} board={makeBoard([task("T-1")], [member("w1", { running: true, terminals: [terminal("T-9")] })])} task={task("T-1")} onShowTerminal={show} onClose={show} onChanged={show} />,
      ],
      [
        "a lead's backup",
        <TaskDrawer
          bridge={makeHost().bridge}
          board={makeBoard([task("T-1", "working", { assignee: "lead1-b" })], [member("lead1-b", { role: "lead", backupOf: "lead1" })])}
          task={task("T-1", "working", { assignee: "lead1-b" })}
          onShowTerminal={show}
          onClose={show}
          onChanged={show}
        />,
      ],
      ["no dock", <TaskDrawer bridge={makeHost().bridge} board={makeBoard([task("T-1")], [member("w1", { terminals: [terminal("T-1")] })])} task={task("T-1")} onClose={show} onChanged={show} />],
    ];
    for (const [what, element] of cases) {
      const page = mount(element);
      expect(button(page, "Show terminal"), what).toBeUndefined();
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
  });
});

describe("History in a task's drawer", () => {
  it("opens its holder's History over the drawer, and Esc there closes the History alone", async () => {
    const host = makeHost();
    let closed = 0;
    const finished = task("T-1", "finished", { result: "done" });
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([finished])} task={finished} onClose={() => (closed += 1)} onChanged={() => undefined} />);
    await settle();
    const history = button(page, "History");
    expect(history).toBeDefined();
    await act(async () => history?.click());
    await settle();
    const dialog = page.querySelector("dialog");
    expect(dialog?.querySelector("h2")?.textContent).toBe("History");
    expect(dialog?.textContent).toContain("@w1");
    expect(host.calls.some((one) => one.call === "history" && one.of === "w1")).toBe(true);
    // The dialog is beside the drawer, not in it.
    expect(page.querySelector(".drawer dialog")).toBeNull();

    // Esc pressed in the History: the drawer does not hear it; the browser closes the dialog.
    press(dialog?.querySelector("input"), "Escape");
    expect(closed).toBe(0);
    act(() => {
      dialog?.dispatchEvent(new Event("close"));
    });
    expect(page.querySelector("dialog")).toBeNull();
    expect(page.querySelector(".drawer")).not.toBeNull();
    expect(closed).toBe(0);
    // The keyboard is back on History, and Esc there closes the drawer.
    expect(document.activeElement).toBe(button(page, "History"));
    press(document.activeElement, "Escape");
    expect(closed).toBe(1);
  });
});

describe("Cancel task in a task's drawer", () => {
  const AFTER = " It cannot be undone. Files in the project's folder stay untouched.";
  const row = (scope: ParentNode) => scope.querySelector<HTMLElement>("[data-cancel]");
  const question = (scope: ParentNode) => row(scope)?.querySelector(".drawer-hint")?.textContent;
  const buttons = (scope: ParentNode | null | undefined) => [...(scope?.querySelectorAll<HTMLButtonElement>("button") ?? [])];
  const under = (id: string, state: TaskView["state"], feature = "T-4") => task(id, state, { parentFeatureId: feature });
  const feature = (state: TaskView["state"] = "working") => task("T-4", state, { assignee: "lead1" });
  const team = [member("chief", { role: "chief" }), member("lead1", { role: "lead" }), member("w1")];
  // Pressed as in a window, where the button pressed takes the keyboard before it answers.
  const hit = (scope: ParentNode, words: string) => {
    const one = button(scope, words);
    one?.focus();
    one?.click();
  };

  it("is offered quietly for a task under way, asks in its place, and cancels on Confirm", async () => {
    const one = task("T-1");
    const host = makeHost(THREAD, () => cancelled(task("T-1", "cancelled")));
    const said: string[] = [];
    let closed = 0;
    let changed = 0;
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([one])} task={one} onSaid={(words) => said.push(words)} onClose={() => (closed += 1)} onChanged={() => (changed += 1)} />);
    await settle();
    expect(row(page)?.getAttribute("data-cancel")).toBe("ready");
    expect(buttons(row(page)).map((each) => [each.textContent, each.className])).toEqual([["Cancel task", "quiet-button"]]);

    // Asked in its place: no dialog, nothing sent, and the two answers cannot be read as each other.
    act(() => hit(page, "Cancel task"));
    expect(row(page)?.getAttribute("data-cancel")).toBe("confirm");
    expect(question(page)).toBe(`Cancel T-1?${AFTER}`);
    expect(buttons(row(page)).map((each) => [each.textContent, each.className])).toEqual([
      ["Confirm cancel", "danger-button"],
      ["Keep task", "quiet-button"],
    ]);
    expect(page.querySelector("dialog")).toBeNull();
    expect(host.asked()).toEqual([]);

    await act(async () => hit(page, "Confirm cancel"));
    expect(host.asked()).toStrictEqual([{ call: "taskCancel", task_id: "T-1" }]);
    expect(said).toEqual(["Cancelled T-1."]);
    expect(changed).toBe(1);
    expect(closed).toBe(0);
    // Nothing is left to cancel here, before the board is read again too; Esc still closes the drawer.
    expect(row(page)).toBeNull();
    expect(document.activeElement).toBe(page.querySelector(".drawer"));
    press(document.activeElement, "Escape");
    expect(closed).toBe(1);
  });

  it("names the open subtasks that go with a lead's feature, in their order, and no others", () => {
    const tasks = [
      feature(),
      under("T-10", "working"),
      under("T-9", "lined"),
      under("T-5", "finished"),
      under("T-6", "checked"),
      under("T-7", "cancelled"),
      under("T-8", "done"),
      under("T-11", "reopened"),
      // Another feature's, and one that is no feature's.
      under("T-12", "working", "T-3"),
      task("T-13"),
    ];
    const drawer = (all: TaskView[]) => <TaskDrawer bridge={makeHost().bridge} board={makeBoard(all, team)} task={feature()} onClose={() => undefined} onChanged={() => undefined} />;
    const page = mount(drawer(tasks));
    expect(button(page, "Cancel task")).toBeDefined();
    act(() => hit(page, "Cancel task"));
    expect(question(page)).toBe(`Cancel T-4 and 4 open subtasks (T-8, T-9, T-10, T-11)?${AFTER}`);

    // The question follows the board while it is open: one left open is said as one.
    act(() => root?.render(drawer([feature(), under("T-8", "finished"), under("T-9", "waiting"), under("T-10", "cancelled")])));
    expect(question(page)).toBe(`Cancel T-4 and 1 open subtask (T-9)?${AFTER}`);
    act(() => root?.render(drawer([feature(), under("T-9", "finished")])));
    expect(question(page)).toBe(`Cancel T-4?${AFTER}`);
  });

  it("leaves out a subtask a lead holds: it is a feature of its own, and the board does not cancel it", () => {
    const leads = [...team, member("lead2", { role: "lead" }), member("lead2-b", { role: "lead", backupOf: "lead2" })];
    const lone = (all: TaskView[], of: TaskView) => <TaskDrawer bridge={makeHost().bridge} board={makeBoard(all, leads)} task={of} onClose={() => undefined} onChanged={() => undefined} />;
    const held = [
      // By the team's list: a lead, and a lead's backup.
      under("T-6", "working", "T-4"),
      under("T-7", "lined", "T-4"),
      // By the task's own word, with its holder not on the list.
      { ...under("T-8", "waiting"), assignee: "gone", assigneeRole: "lead" as const },
    ];
    held[0]!.assignee = "lead2";
    held[1]!.assignee = "lead2-b";
    const page = mount(lone([feature(), under("T-5", "working"), ...held], feature()));
    act(() => hit(page, "Cancel task"));
    expect(question(page)).toBe(`Cancel T-4 and 1 open subtask (T-5)?${AFTER}`);
    act(() => root?.unmount());
    document.body.replaceChildren();

    // Only those left under it: the feature goes alone, and one cancelled earlier has nothing left to cancel.
    const alone = mount(lone([feature(), ...held], feature()));
    act(() => hit(alone, "Cancel task"));
    expect(question(alone)).toBe(`Cancel T-4?${AFTER}`);
    act(() => root?.unmount());
    document.body.replaceChildren();
    const over = mount(lone([feature("cancelled"), ...held], feature("cancelled")));
    expect(row(over)).toBeNull();
    expect(button(over, "Delete task")).toBeDefined();
  });

  it("is offered for every task not over, and for none that is", () => {
    const show = () => undefined;
    for (const state of ["backlog", "queued", "lined", "working", "waiting", "reopened", "done"] as const) {
      const one = task("T-1", state);
      const page = mount(<TaskDrawer bridge={makeHost().bridge} board={makeBoard([one])} task={one} onClose={show} onChanged={show} />);
      expect(button(page, "Cancel task"), state).toBeDefined();
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
    for (const state of ["finished", "checked", "cancelled"] as const) {
      // Over, with nothing left open under it.
      const one = task("T-4", state);
      const page = mount(<TaskDrawer bridge={makeHost().bridge} board={makeBoard([one, under("T-5", "finished"), under("T-6", "cancelled")])} task={one} onClose={show} onChanged={show} />);
      expect(row(page), state).toBeNull();
      expect(buttons(page).filter((each) => each.textContent?.startsWith("Cancel")), state).toEqual([]);
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
  });

  it("offers a cancelled feature the subtasks an earlier cancel left open, and says it so", async () => {
    const parent = feature("cancelled");
    const host = makeHost(THREAD, () => cancelled(parent, { cascaded: ["T-5", "T-9"], already_cancelled: true }));
    const said: string[] = [];
    const page = mount(
      <TaskDrawer bridge={host.bridge} board={makeBoard([parent, under("T-9", "working"), under("T-5", "waiting"), under("T-6", "finished")], team)} task={parent} onSaid={(words) => said.push(words)} onClose={() => undefined} onChanged={() => undefined} />,
    );
    await settle();
    // Not "Cancel task": the task is cancelled already.
    expect(buttons(row(page)).map((each) => each.textContent)).toEqual(["Cancel 2 open subtasks"]);
    act(() => hit(page, "Cancel 2 open subtasks"));
    expect(question(page)).toBe(`Cancel the 2 open subtasks left under T-4 (T-5, T-9)?${AFTER}`);
    expect(buttons(row(page)).map((each) => each.textContent)).toEqual(["Confirm cancel", "Keep subtasks"]);

    await act(async () => hit(page, "Confirm cancel"));
    expect(host.asked()).toStrictEqual([{ call: "taskCancel", task_id: "T-4" }]);
    expect(said).toEqual(["Cancelled the subtasks left under T-4: T-5, T-9."]);
    expect(row(page)).toBeNull();
    // It is over: Delete task is what is left to do with it.
    expect(button(page, "Delete task")).toBeDefined();
  });

  it("says one subtask left open as one", () => {
    const parent = feature("cancelled");
    const page = mount(<TaskDrawer bridge={makeHost().bridge} board={makeBoard([parent, under("T-5", "lined")], team)} task={parent} onClose={() => undefined} onChanged={() => undefined} />);
    act(() => hit(page, "Cancel 1 open subtask"));
    expect(question(page)).toBe(`Cancel the 1 open subtask left under T-4 (T-5)?${AFTER}`);
    expect(buttons(row(page)).map((each) => each.textContent)).toEqual(["Confirm cancel", "Keep subtask"]);
  });

  it("tells what was cancelled as the board answered it, not as it was counted here", async () => {
    // Here one subtask is open; the board cancelled three, or none, or said the feature was cancelled before.
    const cases: Array<[HostResponse, string]> = [
      [cancelled(feature("cancelled"), { cascaded: ["T-5", "T-6", "T-7"] }), "Cancelled T-4 and its subtasks T-5, T-6, T-7."],
      [cancelled(feature("cancelled"), { cascaded: ["T-6"] }), "Cancelled T-4 and its subtask T-6."],
      [cancelled(feature("cancelled")), "Cancelled T-4."],
      [cancelled(feature("cancelled"), { cascaded: ["T-6"], already_cancelled: true }), "Cancelled the subtask left under T-4: T-6."],
    ];
    for (const [answer, words] of cases) {
      const said: string[] = [];
      const page = mount(
        <TaskDrawer bridge={makeHost(THREAD, () => answer).bridge} board={makeBoard([feature(), under("T-5", "working")], team)} task={feature()} onSaid={(each) => said.push(each)} onClose={() => undefined} onChanged={() => undefined} />,
      );
      act(() => hit(page, "Cancel task"));
      expect(question(page)).toBe(`Cancel T-4 and 1 open subtask (T-5)?${AFTER}`);
      await act(async () => hit(page, "Confirm cancel"));
      expect(said, words).toEqual([words]);
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
  });

  it("keeps the task on Keep task: nothing is sent, and the keyboard stays in the drawer for Esc", async () => {
    const one = task("T-1");
    const host = makeHost(THREAD, () => cancelled(task("T-1", "cancelled")));
    let closed = 0;
    let changed = 0;
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([one])} task={one} onClose={() => (closed += 1)} onChanged={() => (changed += 1)} />);
    await settle();
    act(() => hit(page, "Cancel task"));
    // The keyboard goes to the way out of the question, not to its Confirm.
    expect(document.activeElement).toBe(button(page, "Keep task"));

    act(() => hit(page, "Keep task"));
    expect(row(page)?.getAttribute("data-cancel")).toBe("ready");
    expect(document.activeElement).toBe(button(page, "Cancel task"));
    expect(host.asked()).toEqual([]);
    expect(changed).toBe(0);

    // Asked again, Esc where the keyboard is closes the drawer, and nothing is sent then either.
    act(() => hit(page, "Cancel task"));
    press(document.activeElement, "Escape");
    expect(closed).toBe(1);
    expect(host.asked()).toEqual([]);
  });

  it("holds its buttons while the board answers, and says why when the board refuses", async () => {
    const one = task("T-1");
    let answer: (response: HostResponse) => void = () => undefined;
    const host = makeHost(THREAD, () => new Promise<HostResponse>((resolve) => (answer = resolve)));
    const said: string[] = [];
    let changed = 0;
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([one])} task={one} onSaid={(words) => said.push(words)} onClose={() => undefined} onChanged={() => (changed += 1)} />);
    await settle();
    act(() => hit(page, "Cancel task"));
    await act(async () => hit(page, "Confirm cancel"));
    expect(buttons(row(page)).map((each) => [each.textContent, each.disabled])).toEqual([
      ["Cancelling…", true],
      ["Keep task", true],
    ]);

    await act(async () => answer({ kind: "error", code: "refused", message: "T-1 is already finished and cannot be cancelled" }));
    expect(page.querySelector(".drawer-top .problem")?.textContent).toBe("T-1 is already finished and cannot be cancelled");
    // The question stays, to be answered again or left.
    expect(buttons(row(page)).map((each) => [each.textContent, each.disabled])).toEqual([
      ["Confirm cancel", false],
      ["Keep task", false],
    ]);
    expect(said).toEqual([]);
    expect(changed).toBe(0);
    expect(host.asked()).toHaveLength(1);
  });

  it("asks one question at a time: cancelling and deleting never stand open together", () => {
    const parent = feature("cancelled");
    const page = mount(<TaskDrawer bridge={makeHost().bridge} board={makeBoard([parent, under("T-5", "working")], team)} task={parent} onClose={() => undefined} onChanged={() => undefined} />);
    const sweep = "Cancel 1 open subtask";
    expect(button(page, sweep)).toBeDefined();
    expect(button(page, "Delete task")).toBeDefined();

    // Delete's question takes Cancel away, and its way out is not a "Cancel" either.
    act(() => hit(page, "Delete task"));
    expect(page.querySelector("[data-delete]")?.getAttribute("data-delete")).toBe("confirm");
    expect(row(page)).toBeNull();
    expect(buttons(page.querySelector("[data-delete]")).map((each) => each.textContent)).toEqual(["Confirm delete", "Keep task"]);
    expect(document.activeElement).toBe(button(page, "Keep task"));
    act(() => hit(page, "Keep task"));
    expect(document.activeElement).toBe(button(page, "Delete task"));
    expect(button(page, sweep)).toBeDefined();

    // And Cancel's question takes Delete away.
    act(() => hit(page, sweep));
    expect(row(page)?.getAttribute("data-cancel")).toBe("confirm");
    expect(page.querySelector("[data-delete]")).toBeNull();
    act(() => hit(page, "Keep subtask"));
    expect(button(page, "Delete task")).toBeDefined();
    expect(document.activeElement).toBe(button(page, sweep));
  });

  it("offers Cancel again once the board has been read again and leaves something to cancel", async () => {
    const leads = [...team, member("lead2", { role: "lead" })];
    const host = makeHost(THREAD, () => cancelled(feature("cancelled")));
    const drawer = (of: TaskView, child: Partial<TaskView>, members: MemberView[], change: number) => (
      <TaskDrawer bridge={host.bridge} board={makeBoard([of, { ...under("T-5", "working"), ...child }], members, change)} task={of} onClose={() => undefined} onChanged={() => undefined} />
    );
    // Its one open subtask is a lead's own: the feature is cancelled alone.
    const page = mount(drawer(feature(), { assignee: "lead2" }, leads, 1));
    await settle();
    act(() => hit(page, "Cancel task"));
    await act(async () => hit(page, "Confirm cancel"));
    // Until the board is read again, a second press would only be refused: none is offered, drawn again or not.
    expect(row(page)).toBeNull();
    act(() => root?.render(drawer(feature(), { assignee: "lead2" }, leads, 1)));
    expect(row(page)).toBeNull();

    // Read again, with that lead removed and its task back in the backlog: the board's tasks alone say what can be.
    act(() => root?.render(drawer(feature("cancelled"), { state: "backlog", assignee: null }, team, 2)));
    await settle();
    expect(buttons(row(page)).map((each) => each.textContent)).toEqual(["Cancel 1 open subtask"]);
  });

  it("keeps the keyboard in the drawer when the board takes away the button that held it", async () => {
    const cases: Array<[string, TaskView, TaskView]> = [
      ["Cancel task", task("T-1", "working"), task("T-1", "finished")],
      ["Accept its result", task("T-1", "done", { result: "built" }), task("T-1", "finished", { result: "built" })],
      ["Give it to this worker", task("T-1", "backlog", { assignee: null }), task("T-1", "lined")],
    ];
    for (const [words, before, after] of cases) {
      const host = makeHost();
      let closed = 0;
      const drawer = (of: TaskView, change: number) => <TaskDrawer bridge={host.bridge} board={makeBoard([of], undefined, change)} task={of} onClose={() => (closed += 1)} onChanged={() => undefined} />;
      const page = mount(drawer(before, 1));
      await settle();
      button(page, words)?.focus();
      expect(document.activeElement, words).toBe(button(page, words));

      act(() => root?.render(drawer(after, 2)));
      await settle();
      expect(button(page, words), words).toBeUndefined();
      expect(document.activeElement, words).toBe(page.querySelector(".drawer"));
      press(document.activeElement, "Escape");
      expect(closed, words).toBe(1);
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
  });

  it("leaves the keyboard where the person took it, elsewhere or to nothing, as the board changes", async () => {
    const host = makeHost();
    const drawer = (of: TaskView, change: number) => <TaskDrawer bridge={host.bridge} board={makeBoard([of], undefined, change)} task={of} onClose={() => undefined} onChanged={() => undefined} />;
    // In another panel: the dock's terminal, say.
    const elsewhere = document.createElement("input");
    document.body.append(elsewhere);
    mount(drawer(task("T-1", "working"), 1));
    await settle();
    elsewhere.focus();
    act(() => root?.render(drawer(task("T-1", "finished"), 2)));
    await settle();
    expect(document.activeElement).toBe(elsewhere);
    act(() => root?.unmount());
    document.body.replaceChildren();

    // To nothing (a press on an empty part of the page), after it was on a button the board then takes away.
    const again = mount(drawer(task("T-1", "working"), 1));
    await settle();
    button(again, "Cancel task")?.focus();
    button(again, "Cancel task")?.blur();
    expect(document.activeElement).toBe(document.body);
    act(() => root?.render(drawer(task("T-1", "finished"), 2)));
    await settle();
    expect(button(again, "Cancel task")).toBeUndefined();
    expect(document.activeElement).toBe(document.body);
  });

  it("drops a question the board made untrue, and does not ask it again unasked", async () => {
    const host = makeHost();
    const drawer = (of: TaskView, change: number) => <TaskDrawer bridge={host.bridge} board={makeBoard([of], team, change)} task={of} onClose={() => undefined} onChanged={() => undefined} />;
    const page = mount(drawer(feature("working"), 1));
    await settle();
    act(() => hit(page, "Cancel task"));
    expect(row(page)?.getAttribute("data-cancel")).toBe("confirm");
    expect(document.activeElement).toBe(button(page, "Keep task"));

    // Its lead finishes it: nothing is left to cancel, so nothing is asked; the keyboard stays in the drawer.
    act(() => root?.render(drawer(feature("finished"), 2)));
    await settle();
    expect(row(page)).toBeNull();
    expect(document.activeElement).toBe(page.querySelector(".drawer"));

    // The Chief sends it back: Cancel is offered at rest. The old question is not back, and takes no keyboard.
    act(() => root?.render(drawer(feature("reopened"), 3)));
    await settle();
    expect(row(page)?.getAttribute("data-cancel")).toBe("ready");
    expect(button(page, "Keep task")).toBeUndefined();
    expect(document.activeElement).toBe(page.querySelector(".drawer"));
    expect(host.asked()).toEqual([]);
  });

  it("leaves the keyboard elsewhere when the board closes a question the person had walked away from", async () => {
    const host = makeHost();
    const drawer = (of: TaskView, change: number) => <TaskDrawer bridge={host.bridge} board={makeBoard([of], team, change)} task={of} onClose={() => undefined} onChanged={() => undefined} />;
    const elsewhere = document.createElement("input");
    document.body.append(elsewhere);
    const page = mount(drawer(feature("working"), 1));
    await settle();
    act(() => hit(page, "Cancel task"));
    elsewhere.focus();

    act(() => root?.render(drawer(feature("finished"), 2)));
    await settle();
    expect(row(page)).toBeNull();
    expect(document.activeElement).toBe(elsewhere);
    act(() => root?.render(drawer(feature("reopened"), 3)));
    await settle();
    expect(row(page)?.getAttribute("data-cancel")).toBe("ready");
    expect(document.activeElement).toBe(elsewhere);
  });
});

describe("a task from brief through discussion to result", () => {
  it("shows one scroll in time order, keeping the earlier result, rework and board notices", async () => {
    const one = task("T-1", "done", { needs: ["T-2"], result: "Parser works" });
    const host = makeHost([
      msg(1, { kind: "task", body: "T-1: Title of T-1\n\nBrief for T-1" }),
      msg(2, { kind: "question", body: "Which grammar?", from: "w1", to: "chief" }),
      msg(3, { kind: "answer", body: "The ABNF one", replyTo: "m-2" }),
      msg(4, { kind: "result", body: "T-1 is done: Parser works", from: "w1", to: "chief" }),
      msg(5, { kind: "task", body: "T-1 needs more work: Add tests" }),
      msg(6, { body: "Added the tests", from: "w1", to: "chief" }),
      msg(7, { kind: "result", body: "T-1 is done: Parser works", from: "w1", to: "chief" }),
      msg(8, { kind: "nudge", body: "Review this task", from: "board", fromRole: null, to: "chief" }),
    ]);
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([one, task("T-2", "finished")])} task={one} onClose={() => undefined} onChanged={() => undefined} />);
    await settle();

    expect(page.querySelector("[role='tablist'], [role='tab'], [role='tabpanel']")).toBeNull();
    expect(page.querySelectorAll(".drawer-body")).toHaveLength(1);
    expect(drawerBody(page).tabIndex).toBe(0);
    expect(drawerBody(page).querySelector("[data-section][hidden]")).toBeNull();
    expect(sections(page)).toEqual(["relations", "brief", "discussion", "result", "rework"]);
    expect(messageIds(page)).toEqual(["m-2", "m-3", "m-4", "m-5", "m-6", "m-8"]);
    expect(page.querySelector(".thread-count")?.textContent).toBe("6 messages");
    expect(page.querySelector("[data-id='m-5'] .thread-body")?.textContent).toContain("Add tests");
    expect(page.querySelector("[data-section='brief'] .drawer-text")?.textContent).toBe(one.brief);
    expect(page.querySelector("[data-section='result'] .drawer-text")?.textContent).toBe(one.result);
    expect(host.logCalls()).toBe(1);
    expect(host.asked()).toEqual([]);
  });

  it("leaves no empty discussion for a matching assignment and result, and keeps the inbox reachable", async () => {
    const one = task("T-1", "finished", { result: "Done" });
    const host = makeHost([msg(1, { kind: "task", body: one.brief }), msg(2, { kind: "result", body: "Done" })]);
    const opened: string[] = [];
    const page = mount(
      <TaskDrawer bridge={host.bridge} board={makeBoard([one])} task={one} onOpenTeamInbox={(id) => opened.push(id)} onClose={() => undefined} onChanged={() => undefined} />,
    );
    await settle();
    expect(sections(page)).toEqual(["brief", "result"]);
    expect(messageIds(page)).toEqual([]);
    act(() => button(page, "Open in Team inbox")?.click());
    expect(opened).toEqual(["T-1"]);
  });

  it("uses the title without a brief and places verification after a lead's result", async () => {
    const one = task("T-1", "checked", { assignee: "lead1", brief: "", result: "Ready", checked: { by: "chief", what: "Reviewed" } });
    const host = makeHost([
      msg(1, { kind: "task", body: "T-1: Title of T-1" }),
      msg(2, { body: "Check the docs too" }),
      msg(3, {
        kind: "result", from: "lead1", fromRole: "lead", to: "chief",
        body: "T-1 is finished by its lead, lead1: Ready\n\nThis is the feature's one result; lead1 is free for its next feature. If you find a defect and send it back, lead1 fixes it alongside its current work.",
      }),
    ]);
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([one])} task={one} onClose={() => undefined} onChanged={() => undefined} />);
    await settle();
    expect(sections(page)).toEqual(["brief", "discussion", "result", "checked"]);
    expect(page.querySelector("[data-section='brief'] .drawer-text")?.textContent).toBe(one.title);
    expect(messageIds(page)).toEqual(["m-2"]);
    expect(page.querySelector(".thread-count")?.textContent).toBe("1 message");
  });

  it("keeps extra instructions, later assignments and reports that differ or belong to an earlier round", async () => {
    const one = task("T-1", "done", { result: "Parser works" });
    const host = makeHost([
      msg(1, { kind: "task", body: "T-1: Title of T-1\n\nBrief for T-1\n\nAlso keep the tests" }),
      msg(2, { kind: "result", body: "Parser works" }),
      msg(3, { kind: "task", body: one.brief }),
      msg(4, { kind: "result", body: "T-1 is done: Parser works with a workaround" }),
    ]);
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([one])} task={one} onClose={() => undefined} onChanged={() => undefined} />);
    await settle();
    expect(messageIds(page)).toEqual(["m-1", "m-2", "m-3", "m-4"]);
  });

  it("keeps the previous report before a rework request while the task still holds that result", async () => {
    const one = task("T-1", "working", { result: "First attempt" });
    const host = makeHost([
      msg(1, { kind: "task", body: one.brief }),
      msg(2, { kind: "result", body: "First attempt" }),
      msg(3, { kind: "task", body: "T-1 needs more work: fix the tests" }),
    ]);
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([one])} task={one} onClose={() => undefined} onChanged={() => undefined} />);
    await settle();
    expect(messageIds(page)).toEqual(["m-2", "m-3"]);
  });

  it("keeps the keyboard and unfolded messages across refreshes and rereads only when the board changes", async () => {
    const host = makeHost();
    const one = task("T-1");
    const drawer = (change: number) => <TaskDrawer bridge={host.bridge} board={makeBoard([one], undefined, change)} task={one} onClose={() => undefined} onChanged={() => undefined} />;
    const page = mount(drawer(1));
    await settle();

    const fold = button(page, "Show more")!;
    fold.focus();
    act(() => fold.click());
    expect(fold.getAttribute("aria-expanded")).toBe("true");
    expect(host.logCalls()).toBe(1);
    act(() => root?.render(drawer(2)));
    await settle();
    expect(host.logCalls()).toBe(2);
    expect(document.activeElement).toBe(fold);
    expect(messageIds(page)).toEqual(["m-1", "m-2", "m-3"]);
    expect(fold.getAttribute("aria-expanded")).toBe("true");
    expect(page.querySelector("[data-id='m-2'] .thread-body")?.hasAttribute("data-folded")).toBe(false);
  });
});

describe("a task's thread", () => {
  it("folds a long message behind Show more and shows a short one whole", async () => {
    const page = mount(<TaskDrawer bridge={makeHost().bridge} board={makeBoard([task("T-1")])} task={task("T-1")} onClose={() => undefined} onChanged={() => undefined} />);
    await settle();
    const long = page.querySelector("[data-id='m-2']")!;
    const fold = long.querySelector<HTMLButtonElement>(".thread-fold")!;
    const body = long.querySelector(".thread-body")!;
    expect(fold.textContent).toBe("Show more");
    expect(fold.getAttribute("aria-expanded")).toBe("false");
    expect(fold.getAttribute("aria-controls")).toBe(body.id);
    expect(body.getAttribute("data-folded")).toBe("true");
    // Folded is only drawn short: every word is still there.
    expect(body.textContent).toContain("Line 30 of what was found");

    act(() => fold.click());
    expect(fold.textContent).toBe("Show less");
    expect(fold.getAttribute("aria-expanded")).toBe("true");
    expect(body.hasAttribute("data-folded")).toBe(false);
    act(() => fold.click());
    expect(fold.getAttribute("aria-expanded")).toBe("false");

    for (const id of ["m-1", "m-3"]) {
      expect(page.querySelector(`[data-id='${id}'] .thread-fold`), id).toBeNull();
      expect(page.querySelector(`[data-id='${id}'] .thread-body`)?.hasAttribute("data-folded"), id).toBe(false);
    }
  });

  it("opens at the brief and follows new messages only after the reader scrolls to the end", async () => {
    let log = THREAD;
    const host = {
      onEvent: () => () => undefined,
      request: (request: Parameters<Bridge["request"]>[0]): Promise<HostResponse> =>
        request.op === "board" && request.call.call === "logPage" ? Promise.resolve({ kind: "board", reply: { reply: "logPage", messages: log, has_more: false } }) : Promise.resolve({ kind: "ok" }),
    } satisfies Bridge;
    const one = task("T-1");
    const drawer = (change: number) => <TaskDrawer bridge={host} board={makeBoard([one], undefined, change)} task={one} onClose={() => undefined} onChanged={() => undefined} />;
    const page = mount(drawer(1));
    // Give the shared body dimensions before the first log page arrives.
    const body = drawerBody(page);
    let height = 1000;
    let top = 0;
    Object.defineProperty(body, "scrollHeight", { get: () => height });
    Object.defineProperty(body, "clientHeight", { get: () => 300 });
    Object.defineProperty(body, "scrollTop", { get: () => top, set: (value: number) => (top = Math.min(value, height - 300)) });
    const scrollTo = (value: number) => {
      body.scrollTop = value;
      act(() => {
        body.dispatchEvent(new Event("scroll"));
      });
    };

    await settle();
    expect(top).toBe(0);
    scrollTo(700);

    // A new message, read at the bottom: followed.
    log = [...THREAD, msg(4, { body: "one more" })];
    height = 1100;
    act(() => root?.render(drawer(2)));
    await settle();
    expect(top).toBe(800);

    // Unfolding one is reading it: neither a receipt nor a new message moves the thread then.
    act(() => button(page.querySelector("[data-id='m-2']")!, "Show more")?.click());
    height = 1600;
    log = log.map((each) => (each.id === "m-4" ? { ...each, readAtMs: BASE } : each));
    act(() => root?.render(drawer(3)));
    await settle();
    expect(top).toBe(800);
    log = [...log, msg(5, { body: "and another" })];
    height = 1700;
    act(() => root?.render(drawer(4)));
    await settle();
    expect(top).toBe(800);

    // Scrolled back to the bottom, it follows again.
    scrollTo(1400);
    log = [...log, msg(6, { body: "the last" })];
    height = 1800;
    act(() => root?.render(drawer(5)));
    await settle();
    expect(top).toBe(1500);

    // A reader looking back through the discussion stays there.
    scrollTo(900);
    log = [...log, msg(7)];
    height = 1900;
    act(() => root?.render(drawer(6)));
    await settle();
    expect(top).toBe(900);
  });

  it("calls a message long past its characters or its lines", () => {
    expect(isLongMessage("x".repeat(FOLD_CHARS))).toBe(false);
    expect(isLongMessage("x".repeat(FOLD_CHARS + 1))).toBe(true);
    expect(isLongMessage(Array.from({ length: 16 }, () => "a").join("\n"))).toBe(false);
    expect(isLongMessage(Array.from({ length: 17 }, () => "a").join("\n"))).toBe(true);
  });

  it("puts messages under the local day they were sent", async () => {
    const page = mount(<TaskDrawer bridge={makeHost().bridge} board={makeBoard([task("T-1")])} task={task("T-1")} onClose={() => undefined} onChanged={() => undefined} />);
    await settle();
    const day = formatLocalTime(BASE + 60_000).slice(0, 10);
    const heads = [...page.querySelectorAll(".thread-day-head")].map((one) => one.textContent);
    expect(heads).toEqual([dayWords(day)]);
    expect(heads[0]).toContain(day);
  });
});

describe("Markdown in a task's drawer", () => {
  it("draws the brief, result, what was verified and each message as safe Markdown", async () => {
    const brief = ["## Goal", "", "Use `pnpm` and read [the docs](https://example.com/docs).", "", "- one", "- two", "", "[bad](javascript:alert(1)) <script>alert(1)</script>"].join("\n");
    const result = ["| file | lines |", "| --- | --- |", "| a.ts | 12 |", "", "```ts", "const x = 1;", "```"].join("\n");
    const checked = task("T-1", "checked", { brief, result, checked: { by: "chief", what: "Ran **all** tests" } });
    const page = mount(<TaskDrawer bridge={makeHost().bridge} board={makeBoard([checked])} task={checked} onClose={() => undefined} onChanged={() => undefined} />);
    await settle();

    const briefText = page.querySelector("[data-section='brief'] .drawer-text")!;
    expect(briefText.tagName).toBe("DIV");
    expect(briefText.querySelector(".md-heading")?.textContent).toBe("Goal");
    expect(briefText.querySelector("code.md-inline-code")?.textContent).toBe("pnpm");
    expect(briefText.querySelector("a.md-link")?.getAttribute("href")).toBe("https://example.com/docs");
    expect(briefText.querySelectorAll("ul.md-list li")).toHaveLength(2);
    // Nothing but http(s) links, and no markup from the words.
    expect(briefText.querySelectorAll("a")).toHaveLength(1);
    expect(page.querySelector("script")).toBeNull();
    expect(briefText.textContent).toContain("<script>alert(1)</script>");

    const resultText = page.querySelector("[data-section='result'] .drawer-text")!;
    expect(resultText.querySelector(".md-table table td")?.textContent).toBe("a.ts");
    expect(resultText.querySelector("pre.md-code")?.getAttribute("data-lang")).toBe("ts");
    expect(page.querySelector("[data-section='checked'] .drawer-text strong")?.textContent).toBe("all");

    const answer = page.querySelector("[data-id='m-3'] .thread-body")!;
    expect(answer.querySelector("strong")?.textContent).toBe("clear");
    expect(answer.querySelector("code.md-inline-code")?.textContent).toBe("pnpm");
    expect(answer.querySelector("a.md-link")?.getAttribute("href")).toBe("https://example.com/docs");
  });
});

describe("the drawer's width", () => {
  it("widens and comes back on asking, and keeps the choice for the next task", () => {
    const drawer = (id: string) => <TaskDrawer key={id} bridge={makeHost().bridge} board={makeBoard([task(id)])} task={task(id)} onClose={() => undefined} onChanged={() => undefined} />;
    const page = mount(drawer("T-1"));
    const toggle = () => page.querySelector<HTMLButtonElement>(".drawer-width")!;
    expect(toggle().textContent).toBe("Wide view");
    expect(toggle().getAttribute("aria-pressed")).toBe("false");
    expect(toggle().getAttribute("data-tip")).toBe("Widen");
    expect(page.querySelector(".drawer")?.hasAttribute("data-wide")).toBe(false);

    act(() => toggle().click());
    expect(toggle().getAttribute("aria-pressed")).toBe("true");
    expect(toggle().getAttribute("data-tip")).toBe("Restore width");
    expect(page.querySelector(".drawer")?.getAttribute("data-wide")).toBe("true");

    // Another task's drawer opens as wide.
    act(() => root?.render(drawer("T-2")));
    expect(page.querySelector(".drawer")?.getAttribute("aria-label")).toBe("Task T-2");
    expect(toggle().getAttribute("aria-pressed")).toBe("true");

    act(() => toggle().click());
    expect(toggle().getAttribute("aria-pressed")).toBe("false");
    expect(page.querySelector(".drawer")?.hasAttribute("data-wide")).toBe(false);
  });
});

describe("local time", () => {
  it("formats a time in this computer's own zone, whatever it is", () => {
    const at = new Date(2026, 11, 9, 14, 1, 30).getTime();
    expect(formatLocalTime(at)).toBe("2026-12-09 14:01");
    expect(formatLocalTime(new Date(2026, 0, 2, 3, 4).getTime())).toBe("2026-01-02 03:04");
  });

  it("says a time that cannot be placed as unknown", () => {
    for (const bad of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY, 8.64e15 + 1]) {
      expect(formatLocalTime(bad), String(bad)).toBe(UNKNOWN_TIME);
    }
  });

  it("names the thread's days: today, yesterday, else the weekday", () => {
    const now = new Date(2026, 11, 9, 10, 0).getTime();
    expect(dayWords("2026-12-09", now)).toBe("Today · 2026-12-09");
    expect(dayWords("2026-12-08", now)).toBe("Yesterday · 2026-12-08");
    expect(dayWords("2026-12-07", now)).toBe("Monday · 2026-12-07");
    expect(dayWords(UNKNOWN_TIME, now)).toBe("Unknown day");
  });
});

// `QM-08`, `QM-13`: the refused attempt a task carries, and "Give T-9 to" for a task the host
// holds in place. Times are local clock times, built from local parts: 13 January 2027, 15:00.
describe("a task's refused attempt in its drawer", () => {
  const at = (hour: number, minute: number) => new Date(2027, 0, 13, hour, minute).getTime();
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ["Date"], now: at(15, 0) });
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  const refusal = (coverage: Coverage): NonNullable<TaskView["refusal"]> => ({ member: "w3", heading: "Usage limit reached", atMs: at(14, 2), coverage });
  const heldTask = (over: Partial<TaskView> = {}) => task("T-9", "working", { assignee: "w3", refusal: refusal({ state: "held", why: { reason: "noBackup" } }), ...over });
  const team = () => [
    member("chief", { role: "chief" }), member("lead1", { role: "lead" }),
    member("w3"), member("w3-b", { backupOf: "w3" }), member("w4", { harness: "pi" }), member("w5", { harness: "claude" }),
  ];
  /** A host that answers `taskAssign` as the test says, and reads an empty thread. */
  function giving(answer: () => HostResponse) {
    const calls: BoardCall[] = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: (request): Promise<HostResponse> => {
        if (request.op !== "board") return Promise.resolve({ kind: "ok" });
        if (request.call.call === "logPage") return Promise.resolve({ kind: "board", reply: { reply: "logPage", messages: [], has_more: false } });
        calls.push(request.call);
        return Promise.resolve(request.call.call === "taskAssign" ? answer() : { kind: "ok" });
      },
    };
    return { bridge, calls };
  }
  const drawer = (bridge: Bridge, of: TaskView, members = team()) => (
    <TaskDrawer bridge={bridge} board={makeBoard([of], members)} task={of} onClose={() => undefined} onChanged={() => undefined} />
  );
  const lines = (page: ParentNode) => [...page.querySelectorAll(".drawer-refusal > span")].map((one) => one.textContent);
  const give = (page: ParentNode) => page.querySelector<HTMLElement>('[data-give="held"]');
  /** The give's buttons, each as its words and whatever is set to be read over or beside them. */
  const presses = (page: ParentNode) =>
    [...(give(page)?.querySelectorAll("button") ?? [])].map((one) => [one.textContent, ...["aria-label", "aria-labelledby", "aria-describedby", "title"].map((set) => one.getAttribute(set))]);
  /** One button, with nothing set over its words: what is seen is the whole of its name. */
  const worded = (words: string) => [[words, null, null, null, null]];
  /** Picks a member in the give's list, as a person does. */
  const choose = (page: ParentNode, name: string) =>
    act(() => {
      const list = give(page)!.querySelector<HTMLSelectElement>("select")!;
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set?.call(list, name);
      list.dispatchEvent(new Event("change", { bubbles: true }));
    });
  const pressGive = async (page: ParentNode) => {
    act(() => give(page)!.querySelector<HTMLButtonElement>("button")!.click());
    await settle();
  };

  it("says whose attempt was refused and what holds the task, and offers to give it to another member (QM-A23)", async () => {
    const host = giving(() => ({ kind: "ok" }));
    const page = mount(drawer(host.bridge, heldTask()));
    await settle();
    expect(page.querySelector(".drawer-refusal")?.getAttribute("data-tone")).toBe("hold");
    expect(lines(page)).toEqual(["Usage limit reached · refused 14:02 on @w3", "T-9 on hold · no backup"]);
    const when = page.querySelector(".drawer-refusal time")!;
    expect([when.textContent, when.getAttribute("datetime")]).toEqual(["14:02", new Date(at(14, 2)).toISOString()]);
    // Any other member that takes tasks: never the refused one, a backup, a Lead or the Chief.
    const pick = give(page)!.querySelector<HTMLSelectElement>("select")!;
    expect(pick.getAttribute("aria-label")).toBe("Give T-9 to");
    expect([...pick.options].map((one) => [one.value, one.textContent])).toEqual([["w4", "@w4 · Pi"], ["w5", "@w5 · Claude Code"]]);
    // Its one button says the task and the member chosen, the first as it opens, and is named by those words.
    expect(presses(page)).toEqual(worded("Give T-9 to @w4"));
    expect(give(page)!.querySelector(".drawer-hint")?.textContent).toBe(
      "T-9 keeps its number, coordinator, history and answers. It moves only once @w3's terminal is confirmed stopped.",
    );
    // Trying the member again is the member's own control, on its row and its card: not the task's.
    expect(page.textContent).not.toMatch(/Try (@\S+ )?again|cooldown|Reported|in ~\d/i);
    expect(host.calls).toEqual([]);
    // Pressed as it opened, it asks for the member it names, once.
    await pressGive(page);
    expect(host.calls).toEqual([{ call: "taskAssign", task_id: "T-9", member: "w4" }]);
  });

  it("tells the host's own reply to a give: moved, in line, still blocked with its reason, or refused", async () => {
    let answer: HostResponse = { kind: "ok" };
    const host = giving(() => answer);
    const page = mount(drawer(host.bridge, heldTask()));
    await settle();
    const pick = () => give(page)!.querySelector<HTMLSelectElement>("select")!;
    const told = () => [page.querySelector(".drawer-said")?.textContent ?? null, page.querySelector('.problem[role="alert"]')?.textContent ?? null];
    const replied = (now: TaskView): HostResponse => ({ kind: "board", reply: { reply: "task", task: now } });

    // Moved at once: the chosen member has it. The list keeps its name, and the button says the choice.
    choose(page, "w5");
    expect([pick().getAttribute("aria-label"), pick().value]).toEqual(["Give T-9 to", "w5"]);
    expect(presses(page)).toEqual(worded("Give T-9 to @w5"));
    answer = replied(heldTask({ assignee: "w5", refusal: refusal({ state: "moved", to: "w5", by: "you" }) }));
    await pressGive(page);
    expect(host.calls).toEqual([{ call: "taskAssign", task_id: "T-9", member: "w5" }]);
    expect(told()).toEqual(["T-9 moved to @w5.", null]);
    // The chosen member is busy: the task waits in its line.
    answer = replied(heldTask({ assignee: "w5", state: "lined" }));
    await pressGive(page);
    expect(told()).toEqual(["T-9 waits in @w5's line.", null]);
    // The outgoing terminal's stop was not confirmed: the task stays, and the reason is the host's record.
    answer = replied(heldTask({ refusal: refusal({ state: "blocked", to: "w5" }) }));
    await pressGive(page);
    expect(told()).toEqual([null, "Move of T-9 to @w5 blocked: its terminal did not confirm its stop."]);
    // Still with its member and no record why: only what the reply shows is said.
    const bare = heldTask();
    delete bare.refusal;
    answer = replied(bare);
    await pressGive(page);
    expect(told()).toEqual([null, "T-9 was not moved to @w5 and is with @w3."]);
    // A refusal is said in the host's words, and no success with it.
    answer = { kind: "error", code: "refused", message: "T-9 was not moved: @w3's terminal did not confirm its stop" };
    await pressGive(page);
    expect(told()).toEqual([null, "T-9 was not moved: @w3's terminal did not confirm its stop"]);
    expect(host.calls).toHaveLength(5);
  });

  it("offers the give for a blocked move too, and says so when no other member can take the task", async () => {
    const host = giving(() => ({ kind: "ok" }));
    const blocked = heldTask({ refusal: refusal({ state: "blocked", to: "w3-b" }) });
    const page = mount(drawer(host.bridge, blocked));
    await settle();
    expect(page.querySelector(".drawer-refusal")?.getAttribute("data-tone")).toBe("hold");
    expect(lines(page)).toEqual(["Usage limit reached · refused 14:02 on @w3", "Move of T-9 to @w3-b blocked: its terminal did not confirm its stop"]);
    // Worded as for a held task: the first member that can take it, then the one chosen, each asked for as named.
    expect(give(page)?.querySelector("select")?.getAttribute("aria-label")).toBe("Give T-9 to");
    expect(presses(page)).toEqual(worded("Give T-9 to @w4"));
    await pressGive(page);
    choose(page, "w5");
    expect(presses(page)).toEqual(worded("Give T-9 to @w5"));
    await pressGive(page);
    expect(host.calls).toEqual([
      { call: "taskAssign", task_id: "T-9", member: "w4" },
      { call: "taskAssign", task_id: "T-9", member: "w5" },
    ]);

    act(() => root?.render(drawer(host.bridge, heldTask(), [member("chief", { role: "chief" }), member("w3"), member("w3-b", { backupOf: "w3" })])));
    await settle();
    expect(give(page)?.querySelector("select, button")).toBeNull();
    expect(give(page)?.textContent).toBe("No other member can take T-9. Hire one in Project settings, or try @w3 again.");
  });

  it("keeps whose attempt was refused apart from who has the task now, once the Chief or the person gave it on (QM-A32)", async () => {
    const host = giving(() => ({ kind: "ok" }));
    const given = (by: string, over: Partial<TaskView> = {}) => heldTask({ assignee: "w4", refusal: refusal({ state: "moved", to: "w4", by }), ...over });
    const meta = (page: ParentNode) => page.querySelector(".drawer-meta")?.textContent ?? "";
    const page = mount(drawer(host.bridge, given("chief")));
    await settle();
    // The refusal is still @w3's, and the move is said with who made it. Nothing is on hold any more.
    expect(page.querySelector(".drawer-refusal")?.getAttribute("data-tone")).toBe("neutral");
    expect(lines(page)).toEqual(["Usage limit reached · refused 14:02 on @w3", "T-9 moved to @w4 by @chief"]);
    // Who has it now is the task's own line, from its assignee: @w3 is named only as where it was refused.
    expect(meta(page)).toContain("assigned to @w4 (Pi)");
    expect(meta(page)).not.toContain("@w3");
    // It is no longer the host's held task: nothing to give, and no retry of the task's own.
    expect(give(page)).toBeNull();
    expect([...page.querySelectorAll("button")].map((one) => one.textContent).filter((words) => words?.startsWith("Give "))).toEqual([]);
    expect(page.textContent).not.toMatch(/Try (@\S+ )?again|on hold|blocked|cooldown|in ~\d/i);

    // Given by the person to a busy member: it waits in that member's line, with the same two facts.
    act(() => root?.render(drawer(host.bridge, given("you", { state: "lined" }))));
    await settle();
    expect(page.querySelector(".drawer-refusal")?.getAttribute("data-tone")).toBe("neutral");
    expect(lines(page)).toEqual(["Usage limit reached · refused 14:02 on @w3", "T-9 moved to @w4 by you"]);
    expect(meta(page)).toContain("assigned to @w4 (Pi)");
    expect(give(page)).toBeNull();

    // A refusal from an earlier day is dated here as on the Board (QM-A25), with its own instant.
    const yesterday = new Date(2027, 0, 12, 14, 2).getTime();
    act(() => root?.render(drawer(host.bridge, heldTask({ refusal: { ...refusal({ state: "held", why: { reason: "noBackup" } }), atMs: yesterday } }))));
    await settle();
    expect(lines(page)).toEqual(["Usage limit reached · refused Tue 14:02 on @w3", "T-9 on hold · no backup"]);
    const when = page.querySelector(".drawer-refusal time")!;
    expect([when.textContent, when.getAttribute("datetime")]).toEqual(["Tue 14:02", new Date(yesterday).toISOString()]);
    expect(host.calls).toEqual([]);
  });

  it.each<[string, TaskView, string[] | null, string | null]>([
    ["a task its backup took over", task("T-9", "working", { assignee: "w3-b", refusal: { member: "w3", heading: "Usage limit reached", atMs: new Date(2027, 0, 13, 14, 2).getTime(), coverage: { state: "moved", to: "w3-b" } } }),
      ["Usage limit reached · refused 14:02 on @w3", "T-9 now with @w3-b (backup)"], "neutral"],
    ["a task whose move is under way", task("T-9", "working", { assignee: "w3", refusal: { member: "w3", heading: "Usage limit reached", atMs: new Date(2027, 0, 13, 14, 2).getTime(), coverage: { state: "moving", to: "w3-b" } } }),
      ["Usage limit reached · refused 14:02 on @w3", "Moving T-9 to @w3-b"], "neutral"],
    ["a rate retry, which marks no task", task("T-9", "working", { assignee: "w3" }), null, null],
    ["an older host's task, which carries none", task("T-9", "lined", { assignee: "w3" }), null, null],
    ["a held task that was cancelled since", task("T-9", "cancelled", { assignee: "w3", refusal: { member: "w3", heading: "Usage limit reached", atMs: new Date(2027, 0, 13, 14, 2).getTime(), coverage: { state: "held", why: { reason: "noBackup" } } } }),
      ["Usage limit reached · refused 14:02 on @w3", "T-9 on hold · no backup"], "neutral"],
  ])("offers no give for %s", async (_what, of, said, tone) => {
    const host = giving(() => ({ kind: "ok" }));
    // The member itself shows a live rate error: that is its own row's to say and to retry.
    const rated = member("w3", { limit: { kind: "rate", heading: "Rate limited by provider", task: "T-9", next: { kind: "afterTask", task: "T-9", on: "w3" } } });
    const page = mount(drawer(host.bridge, of, [member("chief", { role: "chief" }), rated, member("w3-b", { backupOf: "w3" }), member("w4")]));
    await settle();
    expect(give(page)).toBeNull();
    expect(page.querySelector('select[aria-label^="Give T-9"], button[aria-label^="Give T-9"]')).toBeNull();
    expect([...page.querySelectorAll("button")].map((one) => one.textContent).filter((words) => words?.startsWith("Give "))).toEqual([]);
    expect(said ? lines(page) : page.querySelector(".drawer-refusal")).toEqual(said);
    expect(page.querySelector(".drawer-refusal")?.getAttribute("data-tone") ?? null).toBe(tone);
    expect(page.textContent).not.toMatch(/Try (@\S+ )?again|Rate limited/);
    expect(host.calls).toEqual([]);
  });

  describe("names and words that agree", () => {
    it.each<[string, string, Coverage, string]>([
      ["a held task", "w3", { state: "held", why: { reason: "noBackup" } }, "T-9 on hold · no backup"],
      ["a blocked move", "w3", { state: "blocked", to: "w3-b" }, "Move of T-9 to @w3-b blocked: its terminal did not confirm its stop"],
      ["a task its backup took", "w3-b", { state: "moved", to: "w3-b" }, "T-9 now with @w3-b (backup)"],
    ])("parts the two lines of %s with a space, so that read or copied they are separate words", async (_what, assignee, coverage, second) => {
      const host = giving(() => ({ kind: "ok" }));
      const page = mount(drawer(host.bridge, heldTask({ assignee, refusal: refusal(coverage) })));
      await settle();
      const whole = page.querySelector(".drawer-refusal")!;
      // Read as one run, the last word of a line never joins the first of the next ("@w3T-9").
      expect(whole.textContent).toBe(`Usage limit reached · refused 14:02 on @w3 ${second}`);
      // Each is still a line of its own, with its facts and its time as they were.
      expect(lines(page)).toEqual(["Usage limit reached · refused 14:02 on @w3", second]);
      expect([...whole.querySelectorAll("time")].map((one) => [one.textContent, one.getAttribute("datetime")])).toEqual([["14:02", new Date(at(14, 2)).toISOString()]]);
      // Only a space parts them: nothing else is added to what is read.
      expect([...whole.childNodes].filter((node) => node.nodeType === 3).map((node) => node.textContent)).toEqual([" "]);
    });
  });
});

describe("Discussion header bar unread count (ITCS-03)", () => {
  it("shows · N unread alongside pending approval and unreached with zero extra fetches", async () => {
    const log: MessageView[] = [
      msg(1, { kind: "question", from: "w1", to: "chief", body: "Ready?", readAtMs: BASE + 10_000 }),
      msg(2, { kind: "answer", from: "chief", to: "w1", body: "Queued answer 1" }),
      msg(3, { kind: "note", from: "you", to: "w1", body: "Queued note 2" }),
      msg(4, { kind: "note", from: "counsel1", to: "chief", body: "Pending draft", withheld: "pending" }),
      msg(5, { kind: "note", from: "you", to: "w1", body: "Did not arrive", unreached: true }),
      msg(6, { kind: "note", from: "counsel1", to: "chief", body: "Declined draft", withheld: "declined" }),
    ];
    const host = makeHost(log);
    const one = task("T-1");
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([one])} task={one} onClose={() => undefined} onChanged={() => undefined} />);
    await settle();

    // Reuses the existing logPage thread state with zero extra board calls.
    expect(host.logCalls()).toBe(1);
    expect(host.asked()).toEqual([]);

    const hint = page.querySelector("[data-section='discussion'] .thread-bar-hint");
    expect(hint?.querySelector("[data-tone='pending']")?.textContent).toBe(" · 1 pending approval");
    expect(hint?.querySelector("[data-tone='unread']")?.textContent).toBe(" · 2 unread");
    expect(hint?.querySelector("[data-tone='unreached']")?.textContent).toBe(" · 1 unreached");
    expect(hint?.textContent).toContain("6 messages · local time · 1 pending approval · 2 unread · 1 unreached");
  });

  it("omits · N unread when there are zero unread messages", async () => {
    const log: MessageView[] = [
      msg(1, { kind: "question", from: "w1", to: "chief", body: "Done?", readAtMs: BASE + 10_000 }),
      msg(2, { kind: "note", from: "you", to: "w1", body: "Unreached only", unreached: true }),
      msg(3, { kind: "note", from: "counsel1", to: "chief", body: "Pending draft", withheld: "pending" }),
    ];
    const host = makeHost(log);
    const one = task("T-1");
    const page = mount(<TaskDrawer bridge={host.bridge} board={makeBoard([one])} task={one} onClose={() => undefined} onChanged={() => undefined} />);
    await settle();

    const hint = page.querySelector("[data-section='discussion'] .thread-bar-hint");
    expect(hint?.querySelector("[data-tone='unread']")).toBeNull();
    expect(hint?.textContent).not.toContain("unread");
    expect(hint?.querySelector("[data-tone='pending']")?.textContent).toBe(" · 1 pending approval");
    expect(hint?.querySelector("[data-tone='unreached']")?.textContent).toBe(" · 1 unreached");
  });
});
