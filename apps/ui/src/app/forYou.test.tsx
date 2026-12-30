// @vitest-environment jsdom
// For you shows a harness's own permission prompt as its terminal's strip, answered in the
// member's terminal; the board has no approval of its own (removed, the owner, 2026-12-02).
// That strip can be hidden, for that wait of that terminal and in this window only (`m-4326`).
// What the host's CF4 browser asks of its owner is counted with the rest; what can be done about it
// is told in `browser/browserMount.test.tsx`.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardView } from "../bindings/BoardView";
import type { HostRequest } from "../bindings/HostRequest";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { Osc7501Record } from "../bindings/Osc7501Record";
import type { TerminalView } from "../bindings/TerminalView";
import type { Bridge } from "../host/bridge";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { ForYou, type LoginRequests } from "./Board";
import { groupMarks, lanesOf } from "./lanes";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const worker = (blocked: boolean): MemberView => ({
  name: "w1",
  role: "worker",
  harness: "claude",
  model: null, effort: null, modelName: null,
  args: [],
  paneId: "p1",
  running: true,
  status: blocked ? { state: "blocked", kind: "permission", msg: "Allow writing hello.txt?" } : { state: "working", kind: null, msg: null },
  unread: 0,
  held: null,
  stopped: false,
  startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false,
  note: null,
  availability: { state: "available" as const },
  tier: "standard",
  terminals: [],
});

const board = (blocked: boolean): BoardView => ({
  project: { slug: "p", name: "p", dir: "/p", description: null, paused: false },
  members: [worker(blocked)],
  tasks: [],
  unreadForYou: 0,
  defaultTeamDiffering: [],
  change: 1,
});

/** A terminal's wait as the host counts it: the same prompt asked again is another `seq`. */
const waits = (seq: number | undefined, msg = "Approve plan"): Osc7501Record => ({ state: "blocked", kind: "question", msg, ...(seq === undefined ? {} : { blockedSeq: seq }) });
const working: Osc7501Record = { state: "working" };
/** `name`, with one terminal at `status` on pane `paneId`. */
const at = (name: string, status: Osc7501Record, paneId = `pane-${name}`): MemberView => ({ ...worker(false), name, paneId, status });
/** A member with a terminal for each of several tasks: its own summary is its oldest task's. */
const onTasks = (name: string, ...statuses: Osc7501Record[]): MemberView => {
  const terminals: TerminalView[] = statuses.map((status, n) => ({ task: `T-${n + 1}`, paneId: `pane-${name}-${n + 1}`, running: true, status, held: null }));
  return { ...worker(false), name, paneId: terminals[0]!.paneId, status: terminals[0]!.status, terminals };
};
const pending: MessageView = { id: "m-7", from: "counsel", fromRole: "counsel", to: "chief", taskId: null, kind: "note", body: "A draft.", replyTo: null, createdAtMs: 1, withheld: "pending", revision: 0 };
const of = (members: MemberView[], more: Partial<BoardView> = {}, slug = "p"): BoardView => ({ ...board(false), project: { ...board(false).project, slug, name: slug }, members, ...more });

let root: Root | null = null;
const pressed: string[] = [];
const actions = { onShowTerminal: (name: string, task?: string | null) => pressed.push(`terminal ${name}${task ? ` ${task}` : ""}`), onInbox: () => pressed.push("inbox") };
/** Every request made of the host: hiding a notice makes none. */
const requests: HostRequest[] = [];
const bridge: Bridge = {
  request: async (request) => {
    requests.push(request);
    return { kind: "ok" };
  },
  onEvent: () => () => undefined,
};

let page: HTMLElement;
/** Draws For you, or draws it again as a newer board arrives. */
function drawn(view: BoardView, sessionScope?: string): HTMLElement {
  if (!root) {
    page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
  }
  act(() => root?.render(<ForYou bridge={bridge} board={view} actions={actions} {...(sessionScope ? { sessionScope } : {})} />));
  return page;
}

const strips = (page: HTMLElement) => [...page.querySelectorAll<HTMLElement>(".strip")].map((strip) => strip.dataset.kind);
const titles = (page: HTMLElement) => [...page.querySelectorAll<HTMLElement>(".strip[data-kind='terminal'] .strip-title")].map((title) => title.textContent);
const status = (page: HTMLElement) => page.querySelector(".foryou-status")?.textContent;
const unhide = (page: HTMLElement) => page.querySelector<HTMLButtonElement>(".foryou-unhide");
const press = (page: HTMLElement, words: string) => {
  const button = [...page.querySelectorAll("button")].find((one) => one.textContent === words);
  if (!button) throw new Error(`no button ${words}`);
  act(() => button.click());
};
/** Hides the notice of the `nth` terminal strip, by its ×. */
const hide = (page: HTMLElement, nth = 0) => {
  const button = page.querySelectorAll<HTMLButtonElement>(".strip[data-kind='terminal'] button[aria-label='Hide this notice']")[nth];
  if (!button) throw new Error("no notice to hide");
  button.focus();
  act(() => button.click());
};

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  pressed.length = 0;
  requests.length = 0;
  document.body.replaceChildren();
  sessionStorage.clear();
  vi.restoreAllMocks();
});

describe("For you: a harness's permission prompt", () => {
  it("shows a harness's prompt as its terminal's strip, and no approval of the board's", () => {
    const page = drawn(board(true));
    expect(strips(page)).toEqual(["terminal"]);
    expect(page.textContent).toContain("waits for you in its terminal: Allow writing hello.txt?");
    expect(page.textContent).not.toContain("approval");
    press(page, "Show terminal");
    expect(pressed).toEqual(["terminal w1"]);
  });

  it("shows nothing when nothing waits", () => {
    const page = drawn(board(false));
    expect(strips(page)).toEqual([]);
  });
});

describe("For you: the host's CF4 browser waits for its owner", () => {
  it("counts its one card with the rest and puts it first, on a board where nothing else waits too", () => {
    const logins: LoginRequests = {
      pending: [],
      hostLabel: "Local",
      state: "awaitingAllow",
      onShowBrowser: async () => null,
      onStop: async () => null,
      onDone: async () => null,
      onDismiss: async () => null,
    };
    page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    const draw = (view: BoardView, state: LoginRequests["state"]) => act(() => root?.render(<ForYou bridge={bridge} board={view} actions={{ ...actions, logins: { ...logins, state } }} />));

    draw(board(false), "awaitingAllow");
    expect(strips(page)).toEqual(["browser-step"]);
    expect(status(page)).toBe("1 waiting");
    expect(page.querySelector(".foryou")?.hasAttribute("data-empty")).toBe(false);
    draw({ ...board(true), unreadForYou: 1 }, "disconnected");
    expect(strips(page)).toEqual(["browser-step", "terminal", "question"]);
    expect(status(page)).toBe("3 waiting");
    draw(board(false), "ready");
    expect(strips(page)).toEqual([]);
    expect(status(page)).toBe("Nothing waiting");
    expect(requests).toEqual([]);
  });
});

describe("For you: hiding a terminal's notice (m-4326)", () => {
  it("hides only that notice, at a discreet × beside Show terminal, and asks nothing of the host", () => {
    const view = of([at("w1", waits(1)), at("w2", waits(1, "Allow bash?"))], { unreadForYou: 2, pendingApprovals: [pending] });
    const page = drawn(view);
    expect(strips(page)).toEqual(["approval", "terminal", "terminal", "question"]);
    expect(status(page)).toBe("5 waiting");
    // The × is on a terminal's strip only, after the way to its terminal: a real button, named.
    const hides = [...page.querySelectorAll<HTMLButtonElement>("button[aria-label='Hide this notice']")];
    expect(hides.map((one) => one.closest(".strip")?.getAttribute("data-kind"))).toEqual(["terminal", "terminal"]);
    expect(hides.map((one) => [one.type, one.title, one.textContent, one.previousElementSibling?.textContent])).toEqual([
      ["button", "Hide this notice", "×", "Show terminal"],
      ["button", "Hide this notice", "×", "Show terminal"],
    ]);
    hide(page, 0);
    expect(strips(page)).toEqual(["approval", "terminal", "question"]);
    expect(titles(page)).toEqual(["@w2 waits for you in its terminal: Allow bash?"]);
    expect(status(page)).toBe("4 waiting");
    expect(page.querySelector(".foryou")?.getAttribute("data-empty")).toBeNull();
    // What was hidden is counted, and shown again at a press: named in full to a screen reader.
    expect(unhide(page)?.textContent).toBe("Show 1 hidden");
    expect(unhide(page)?.getAttribute("aria-label")).toBe("Show 1 hidden terminal notice");
    expect(page.querySelector(".foryou-head")?.textContent).not.toContain("approval");
    // The × went with its strip: the keyboard is on what brings it back.
    expect(document.activeElement).toBe(unhide(page));
    // The Counsel's draft and the inbox are as they were, and can still be acted on.
    expect(page.querySelector(".strip[data-kind='approval']")?.textContent).toContain("awaiting your approval");
    expect([...page.querySelectorAll(".strip[data-kind='approval'] button")].map((one) => one.textContent)).toEqual(["Approve & send", "Edit", "Decline"]);
    expect(page.querySelector(".strip[data-kind='question']")?.textContent).toContain("2 unread messages in your board inbox.");
    // Nothing was sent, typed, approved or declined; no terminal was gone to.
    expect(requests).toEqual([]);
    expect(pressed).toEqual([]);
    hide(page, 0);
    expect(unhide(page)?.textContent).toBe("Show 2 hidden");
    expect(unhide(page)?.getAttribute("aria-label")).toBe("Show 2 hidden terminal notices");
    expect(status(page)).toBe("3 waiting");
    expect(requests).toEqual([]);
  });

  it("keeps a hidden notice hidden through the board's refreshes", () => {
    const page = drawn(of([at("w1", waits(1))]));
    hide(page);
    expect(strips(page)).toEqual([]);
    // The board again, changed elsewhere; and again, its terminal saying the same wait anew.
    drawn(of([at("w1", waits(1))], { change: 2, unreadForYou: 1 }));
    expect(strips(page)).toEqual(["question"]);
    drawn(of([at("w1", { ...waits(1), progress: 40 })], { change: 3 }));
    expect(strips(page)).toEqual([]);
    expect(unhide(page)?.textContent).toBe("Show 1 hidden");
    // Drawn from nothing, as on coming back to its project: still hidden.
    act(() => root?.unmount());
    root = null;
    const again = drawn(of([at("w1", waits(1))], { change: 4 }));
    expect(strips(again)).toEqual([]);
    expect(unhide(again)?.textContent).toBe("Show 1 hidden");
  });

  it("shows a terminal's next prompt, even one of the same words that no board in between told apart", () => {
    const page = drawn(of([at("w1", waits(1))]));
    hide(page);
    expect(strips(page)).toEqual([]);
    // Answered and asked again between two boards: only the host's count says it is another.
    drawn(of([at("w1", waits(2))], { change: 2 }));
    expect(titles(page)).toEqual(["@w1 waits for you in its terminal: Approve plan"]);
    expect(unhide(page)).toBeNull();
    expect(status(page)).toBe("1 waiting");
    // The earlier wait is forgotten: its count coming back hides nothing.
    drawn(of([at("w1", waits(1))], { change: 3 }));
    expect(strips(page)).toEqual(["terminal"]);
  });

  it("shows a prompt of other words, and from an older host the same prompt once its terminal was seen not to wait", () => {
    const page = drawn(of([at("w1", waits(1))]));
    hide(page);
    drawn(of([at("w1", waits(2, "Allow bash?"))], { change: 2 }));
    expect(titles(page)).toEqual(["@w1 waits for you in its terminal: Allow bash?"]);

    // An older host counts no waits: a prompt is told by its kind and words.
    drawn(of([at("old", waits(undefined))], { change: 3 }));
    hide(page);
    expect(strips(page)).toEqual([]);
    drawn(of([at("old", waits(undefined))], { change: 4 }));
    expect(strips(page)).toEqual([]);
    // Other words are another prompt at once.
    drawn(of([at("old", waits(undefined, "Allow bash?"))], { change: 5 }));
    expect(strips(page)).toEqual(["terminal"]);
    hide(page);
    // The same words again, after the terminal was seen at work: another prompt.
    drawn(of([at("old", working)], { change: 6 }));
    expect(unhide(page)).toBeNull();
    drawn(of([at("old", waits(undefined, "Allow bash?"))], { change: 7 }));
    expect(titles(page)).toEqual(["@old waits for you in its terminal: Allow bash?"]);
  });

  it("shows the notice of a terminal started anew, whatever its count", () => {
    const page = drawn(of([at("w1", waits(1), "pane-a")]));
    hide(page);
    expect(strips(page)).toEqual([]);
    // Restarted or switched: another pane, counting its waits from one again.
    drawn(of([at("w1", waits(1), "pane-b")], { change: 2 }));
    expect(strips(page)).toEqual(["terminal"]);
    expect(unhide(page)).toBeNull();
    // Nothing is kept of the pane that is gone.
    expect(Object.keys(sessionStorage).filter((key) => key.includes("pane-a"))).toEqual([]);
  });

  it("quiets the panel when every notice is hidden, shows them again at a press, and forgets them once the terminal no longer waits", () => {
    const page = drawn(of([at("w1", waits(1))]));
    hide(page);
    expect(page.querySelector(".foryou")?.getAttribute("data-empty")).toBe("true");
    expect(page.querySelectorAll(".strip")).toHaveLength(0);
    expect(page.querySelector(".strips")).toBeNull();
    expect(status(page)).toBe("Nothing waiting");
    expect(unhide(page)?.textContent).toBe("Show 1 hidden");
    press(page, "Show 1 hidden");
    expect(strips(page)).toEqual(["terminal"]);
    expect(page.querySelector(".foryou")?.getAttribute("data-empty")).toBeNull();
    expect(status(page)).toBe("1 waiting");
    expect(unhide(page)).toBeNull();
    // Its own button went: the keyboard is on the notice shown again.
    expect(document.activeElement?.textContent).toBe("Show terminal");
    expect(requests).toEqual([]);
    // Hidden again, and its terminal answered: nothing is left to show.
    hide(page);
    expect(unhide(page)?.textContent).toBe("Show 1 hidden");
    drawn(of([at("w1", working)], { change: 2 }));
    expect(unhide(page)).toBeNull();
    expect(status(page)).toBe("Nothing waiting");
    expect(page.querySelector(".foryou")?.getAttribute("data-empty")).toBe("true");
    expect(Object.keys(sessionStorage).filter((key) => key.startsWith("cf4.foryou"))).toEqual([]);
  });

  it("puts the keyboard on the first notice shown again, not on one that never left", () => {
    const page = drawn(of([at("alpha", waits(1)), onTasks("beta", working, working, waits(1)), at("gamma", waits(1))]));
    const focused = () => document.activeElement?.closest(".strip")?.querySelector(".strip-title")?.textContent;
    hide(page, 1);
    hide(page, 1);
    expect(titles(page)).toEqual(["@alpha waits for you in its terminal: Approve plan"]);
    press(page, "Show 2 hidden");
    expect(titles(page)).toHaveLength(3);
    // Not alpha's, which was there all along and comes first.
    expect(focused()).toBe("@beta · T-3 waits for you in its terminal: Approve plan");
    expect(document.activeElement?.textContent).toBe("Show terminal");
    // A terminal's notice is told from another's by its member and task, whatever their names.
    expect([...page.querySelectorAll<HTMLElement>(".strip[data-kind='terminal']")].map((strip) => strip.dataset.terminal)).toEqual(["alpha ", "beta T-3", "gamma "]);
  });

  it("hides one terminal of a member with several, and leaves other members, the band's count and other projects alone", () => {
    const view = of([onTasks("w1", working, waits(1)), at("w2", waits(1))]);
    const page = drawn(view);
    expect(titles(page)).toEqual(["@w1 · T-2 waits for you in its terminal: Approve plan", "@w2 waits for you in its terminal: Approve plan"]);
    hide(page, 0);
    expect(titles(page)).toEqual(["@w2 waits for you in its terminal: Approve plan"]);
    expect(unhide(page)?.textContent).toBe("Show 1 hidden");
    // The band still counts w1 among those that wait, by its second terminal, and at work by its first.
    expect(groupMarks(view, lanesOf(view).workers)).toEqual([
      { mark: "working", text: "1 working" },
      { mark: "waiting", text: "2 waiting" },
    ]);
    press(page, "Show terminal");
    expect(pressed).toEqual(["terminal w2"]);

    // Another project, its members and panes named the same: nothing of it is hidden.
    const other = of([onTasks("w1", working, waits(1)), at("w2", waits(1))], {}, "q");
    drawn(other);
    expect(titles(page)).toHaveLength(2);
    expect(unhide(page)).toBeNull();
    hide(page, 1);
    expect(titles(page)).toEqual(["@w1 · T-2 waits for you in its terminal: Approve plan"]);
    // Back on the first: its own notice is still the hidden one, and the other project's hiding is not here.
    drawn(view);
    expect(titles(page)).toEqual(["@w2 waits for you in its terminal: Approve plan"]);
    expect(unhide(page)?.textContent).toBe("Show 1 hidden");
    // Showing this project's again leaves the other's hidden.
    press(page, "Show 1 hidden");
    expect(titles(page)).toHaveLength(2);
    drawn(other);
    expect(titles(page)).toEqual(["@w1 · T-2 waits for you in its terminal: Approve plan"]);
    expect(unhide(page)?.textContent).toBe("Show 1 hidden");
    expect(requests).toEqual([]);
  });

  it("keeps one host's hidden notices from another's, and still hides where session storage cannot be written", () => {
    const view = of([at("w1", waits(1))]);
    const page = drawn(view, "local:1:host-a");
    hide(page);
    expect(strips(page)).toEqual([]);
    // Another machine's terminals are never taken for these.
    drawn(view, "far:2:host-b");
    expect(strips(page)).toEqual(["terminal"]);
    drawn(view, "local:1:host-a");
    expect(strips(page)).toEqual([]);
    press(page, "Show 1 hidden");

    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("no room");
    });
    hide(page);
    expect(strips(page)).toEqual([]);
    expect(unhide(page)?.textContent).toBe("Show 1 hidden");
    drawn({ ...view, change: 2 }, "local:1:host-a");
    expect(strips(page)).toEqual([]);
    press(page, "Show 1 hidden");
    expect(strips(page)).toEqual(["terminal"]);
  });
});

describe("For you, in the window: a hidden notice changes nothing else (m-4326)", () => {
  const connected: LinkState = { kind: "connected", hostVersion: "test", since: 1 };
  const blocked = onTasks("w1", waits(1));
  const view: BoardView = {
    ...of([blocked], { unreadForYou: 1, pendingApprovals: [pending] }),
    tasks: [{ id: "T-1", title: "a task", brief: "", state: "working", assignee: "w1", result: null, changedAtMs: 0, routed: null }],
  };
  const asked: string[] = [];
  const link: Link = {
    state: () => connected,
    onState: () => () => undefined,
    onEvent: () => () => undefined,
    async request(request) {
      asked.push(request.op === "board" ? request.call.call : request.op);
      if (request.op === "board" && request.call.call === "projectList") {
        return { kind: "board", reply: { reply: "projects", projects: [{ ...view.project, inboxForYou: 2 }] } };
      }
      if (request.op === "board" && request.call.call === "show") {
        return { kind: "board", reply: { reply: "board", board: view } };
      }
      return { kind: "ok" };
    },
  };

  it("leaves the Inbox's count, the line under the bar, and the member's own row as they were, and sends nothing", async () => {
    page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<App link={link} />));
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
    const elsewhere = () => ({
      inbox: [...page.querySelectorAll(".command-bar button")].find((one) => one.textContent?.startsWith("Inbox"))?.textContent,
      banner: page.querySelector(".inbox-banner")?.textContent,
      row: page.querySelector("tr[data-member='w1'] .row-status")?.textContent,
      lamp: page.querySelector("tr[data-member='w1'] .lamp")?.getAttribute("data-state"),
      terminals: page.querySelector("tr[data-member='w1']")?.textContent,
    });
    const before = elsewhere();
    expect(before.inbox).toBe("Inbox (2)");
    expect(before.banner).toContain("2 inbox items");
    expect(before.row).toBe("Waiting for you: Approve plan");
    expect(before.lamp).toBe("waiting");
    expect(strips(page)).toEqual(["approval", "terminal", "question"]);
    const sent = asked.length;
    hide(page);
    expect(strips(page)).toEqual(["approval", "question"]);
    expect(unhide(page)?.textContent).toBe("Show 1 hidden");
    expect(elsewhere()).toEqual(before);
    // Kept for the host connected to, not for any: the window says which.
    expect(Object.keys(sessionStorage).filter((key) => key.startsWith("cf4.foryou"))).toEqual(["cf4.foryou.hidden.local:1:::p::pane-w1-1"]);
    press(page, "Show 1 hidden");
    expect(strips(page)).toEqual(["approval", "terminal", "question"]);
    expect(elsewhere()).toEqual(before);
    expect(asked.slice(sent)).toEqual([]);
  });
});
