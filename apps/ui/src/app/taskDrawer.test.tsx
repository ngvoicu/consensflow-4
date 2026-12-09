// @vitest-environment jsdom
// A task's drawer as a task view and a conversation: its Show terminal and History, its Details
// and Messages tabs, its thread's long messages folded, its Markdown, its width, and the local
// time its thread is told in.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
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
  note: null,
  ownHands: false,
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
  changedAtMs: 1,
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

function makeHost(log: MessageView[] = THREAD) {
  const calls: BoardCall[] = [];
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: (request): Promise<HostResponse> => {
      if (request.op !== "board") return Promise.resolve({ kind: "ok" });
      calls.push(request.call);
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
  return { bridge, calls, logCalls: () => calls.filter((one) => one.call === "logPage").length };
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
const tab = (scope: ParentNode, name: "Details" | "Messages") => [...scope.querySelectorAll<HTMLButtonElement>("[role='tab']")].find((one) => one.textContent?.startsWith(name));
const panel = (scope: ParentNode, name: "details" | "messages") => scope.querySelector<HTMLElement>(`[role='tabpanel'][data-panel='${name}']`);
const press = (target: Element | null | undefined, key: string) => {
  act(() => {
    target?.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
  });
};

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

describe("Details and Messages in a task's drawer", () => {
  it("opens on Details, with Messages and its count one press away, as accessible tabs", async () => {
    const page = mount(<TaskDrawer bridge={makeHost().bridge} board={makeBoard([task("T-1")])} task={task("T-1")} onClose={() => undefined} onChanged={() => undefined} />);
    await settle();
    const list = page.querySelector("[role='tablist']");
    expect(list?.getAttribute("aria-label")).toBe("T-1 views");
    expect(tab(page, "Details")?.getAttribute("aria-selected")).toBe("true");
    expect(tab(page, "Details")?.tabIndex).toBe(0);
    expect(tab(page, "Messages")?.getAttribute("aria-selected")).toBe("false");
    expect(tab(page, "Messages")?.tabIndex).toBe(-1);
    expect(tab(page, "Messages")?.textContent).toBe("Messages 3");
    expect(panel(page, "details")?.hidden).toBe(false);
    expect(panel(page, "messages")?.hidden).toBe(true);
    // Each tab says which panel it controls, and each panel which tab names it.
    for (const name of ["details", "messages"] as const) {
      const one = panel(page, name)!;
      expect(document.getElementById(one.getAttribute("aria-labelledby") ?? "")?.getAttribute("aria-controls")).toBe(one.id);
    }
    expect(panel(page, "details")?.querySelector("[data-section='brief']")).not.toBeNull();
    expect(panel(page, "messages")?.getAttribute("data-section")).toBe("messages");

    // Arrow keys move along the tabs (round), Home and End to the ends, and take the keyboard along.
    press(tab(page, "Details"), "ArrowRight");
    expect(tab(page, "Messages")?.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(tab(page, "Messages"));
    expect(panel(page, "messages")?.hidden).toBe(false);
    expect(panel(page, "details")?.hidden).toBe(true);
    press(tab(page, "Messages"), "ArrowRight");
    expect(tab(page, "Details")?.getAttribute("aria-selected")).toBe("true");
    press(tab(page, "Details"), "End");
    expect(tab(page, "Messages")?.getAttribute("aria-selected")).toBe("true");
    press(tab(page, "Messages"), "Home");
    expect(tab(page, "Details")?.getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(tab(page, "Details"));
  });

  it("keeps the loaded thread and the messages unfolded across tab switches and board changes, reading only when the board changes", async () => {
    const host = makeHost();
    const one = task("T-1");
    const drawer = (change: number) => <TaskDrawer bridge={host.bridge} board={makeBoard([one], undefined, change)} task={one} onClose={() => undefined} onChanged={() => undefined} />;
    const page = mount(drawer(1));
    await settle();
    expect(host.logCalls()).toBe(1);

    act(() => tab(page, "Messages")?.click());
    const long = () => page.querySelector("[data-id='m-2']")!;
    act(() => button(long(), "Show more")?.click());
    expect(long().querySelector(".thread-fold")?.getAttribute("aria-expanded")).toBe("true");

    // Back and forth: nothing is read again.
    act(() => tab(page, "Details")?.click());
    act(() => tab(page, "Messages")?.click());
    expect(host.logCalls()).toBe(1);
    expect(long().querySelector(".thread-fold")?.getAttribute("aria-expanded")).toBe("true");

    // The board changes while Details is shown: the thread is read again, and what was unfolded stays so.
    act(() => tab(page, "Details")?.click());
    act(() => root?.render(drawer(2)));
    await settle();
    expect(host.logCalls()).toBe(2);
    act(() => tab(page, "Messages")?.click());
    expect([...page.querySelectorAll("li[data-id]")].map((each) => each.getAttribute("data-id"))).toEqual(["m-1", "m-2", "m-3"]);
    expect(long().querySelector(".thread-fold")?.getAttribute("aria-expanded")).toBe("true");
    expect(long().querySelector(".thread-body")?.hasAttribute("data-folded")).toBe(false);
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

  it("opens at the newest message and follows new ones only while read at the bottom", async () => {
    let log = THREAD;
    const host = {
      onEvent: () => () => undefined,
      request: (request: Parameters<Bridge["request"]>[0]): Promise<HostResponse> =>
        request.op === "board" && request.call.call === "logPage" ? Promise.resolve({ kind: "board", reply: { reply: "logPage", messages: log, has_more: false } }) : Promise.resolve({ kind: "ok" }),
    } satisfies Bridge;
    const one = task("T-1");
    const drawer = (change: number) => <TaskDrawer bridge={host} board={makeBoard([one], undefined, change)} task={one} onClose={() => undefined} onChanged={() => undefined} />;
    const page = mount(drawer(1));
    await settle();
    // jsdom lays nothing out: the thread's panel is given a height, a content height, and a place.
    const messages = panel(page, "messages")!;
    let height = 1000;
    let top = 0;
    Object.defineProperty(messages, "scrollHeight", { get: () => height });
    Object.defineProperty(messages, "clientHeight", { get: () => 300 });
    Object.defineProperty(messages, "scrollTop", { get: () => top, set: (value: number) => (top = Math.min(value, height - 300)) });
    const scrollTo = (value: number) => {
      messages.scrollTop = value;
      act(() => {
        messages.dispatchEvent(new Event("scroll"));
      });
    };

    act(() => tab(page, "Messages")?.click());
    expect(top).toBe(700);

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

    // Each view keeps its own place across switches.
    scrollTo(900);
    act(() => tab(page, "Details")?.click());
    act(() => tab(page, "Messages")?.click());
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
