// @vitest-environment jsdom
// Board UI clarity (`BUC-A1`..`BUC-A3`), read back from the screens as they are drawn: a delivery
// the board gave up on, on a folded band and on the collapsed Board's rail; the line that several
// members share; and the arrow on every panel's fold, wherever the panel is.

import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import type { TerminalView } from "../bindings/TerminalView";
import type { Bridge } from "../host/bridge";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { type BoardActions, BoardPage } from "./Board";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const member = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "worker",
  harness: "codex",
  model: "small", effort: null, modelName: null,
  args: [],
  paneId: null,
  running: false,
  status: null,
  unread: 0,
  held: null,
  stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" as const }, terminals: [],
  tier: over.role === undefined || over.role === "worker" ? "standard" : null,
  off: "ready",
  ...over,
});
const task = (n: number, state: TaskState, assignee: string | null, over: Partial<TaskView> = {}): TaskView => ({
  id: `T-${n}`, title: `task ${n}`, brief: "", state, assignee, result: null, changedAtMs: 0, routed: null, ...over,
});
const board = (members: MemberView[], tasks: TaskView[] = []): BoardView => ({
  project: { slug: "p", name: "p", dir: "/p", description: null, paused: false }, members, tasks, unreadForYou: 0, defaultTeamDiffering: [], change: 1,
});
/** A worker as the host shows it with one task's live terminal: the member's own `held` is that terminal's. */
const live = (name: string, held: string | null, state: string): MemberView => {
  const terminal: TerminalView = { task: "T-1", paneId: `p-${name}`, running: true, status: { state } as TerminalView["status"], held };
  const { off: _, ...rest } = member(name, { unread: 2, paneId: terminal.paneId, running: true, status: terminal.status, held, terminals: [terminal] });
  return rest;
};

const text = (node: Element | null | undefined) => (node?.textContent ?? "").replace(/\s+/g, " ").trim();
const texts = (page: ParentNode, selector: string) => [...page.querySelectorAll(selector)].map(text);

const connected: LinkState = { kind: "connected", hostVersion: "test", since: 1 };
let root: Root | null = null;
/** The app on a host that shows this one board. */
async function app(view: BoardView): Promise<HTMLElement> {
  const link: Link = {
    state: () => connected,
    onState: () => () => undefined,
    onEvent: () => () => undefined,
    async request(req) {
      if (req.op === "board" && req.call.call === "projectList") return { kind: "board", reply: { reply: "projects", projects: [view.project] } };
      if (req.op === "board" && req.call.call === "show") return { kind: "board", reply: { reply: "board", board: view } };
      return { kind: "ok" };
    },
  };
  const page = document.body.appendChild(document.createElement("div"));
  root = createRoot(page);
  await act(async () => root?.render(<App link={link} />));
  await act(async () => {});
  return page;
}
const press = (page: ParentNode, name: string) => {
  const button = page.querySelector<HTMLButtonElement>(`button[aria-label="${name}"], button[title="${name}"]`);
  expect(button, name).not.toBeNull();
  act(() => button?.click());
};

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  vi.restoreAllMocks();
  localStorage.clear();
});

describe("a delivery the board gave up on (BUC-A1)", () => {
  const GAVE_UP = "notified twice without reading its inbox";
  const tasks = [task(1, "working", "w1")];
  const band = "tbody[data-group='worker']";
  const rail = ".board-col[data-collapsed='true'] .col-rail-label";

  it("shows once on the folded band and on the collapsed Board's rail, over an idle live pane with unread messages", async () => {
    const stuck = live("w1", `${GAVE_UP}; see: cf4 screen w1 T-1`, "idle");
    const page = await app(board([member("chief", { role: "chief" }), stuck, member("w2")], tasks));
    // Open, its row says it as it did: unread, idle, and why its messages are held.
    expect(texts(page, "tr[data-member='w1'] :is(.row-unread, .row-status, .row-held)")).toEqual(["2 unread", "Idle", `Held: ${GAVE_UP}; see: cf4 screen w1 T-1`]);
    expect(page.querySelector(".group-marks")).toBeNull();
    press(page, "Hide Board");
    expect(text(page.querySelector(rail))).toBe(`Board · 1 needs attention: @w1: ${GAVE_UP}`);
    expect([...page.querySelectorAll(`${rail} .board-rail-report`)].map((one) => [one.getAttribute("data-tone"), one.getAttribute("title")])).toEqual([["attention", `@w1: ${GAVE_UP}`]]);
    // The rail stays the one button it was: the count is no control and announces nothing by itself.
    expect(page.querySelector(`${rail} :is(button, a, [tabindex], [role], [aria-live])`)).toBeNull();
    act(() => page.querySelector<HTMLButtonElement>(rail)?.click());
    act(() => page.querySelector<HTMLButtonElement>(`${band} .fold-group`)?.click());
    expect(page.querySelector("tr[data-member='w1']")).toBeNull();
    expect(texts(page, `${band} .group-mark`)).toEqual(["1 needs attention"]);
  });

  it("counts two such members, and one once that also has a lost board link, whose words the rail keeps", async () => {
    const lost = { ...live("w1", `board link lost; see: cf4 screen w1 T-1; ${GAVE_UP}; see: cf4 screen w1 T-1`, "done"), boardLinks: [{ task: "T-1", state: "lost", action: "personInspect", sinceMs: 1 }] } satisfies MemberView;
    const other = live("w2", "notified, but no turn started; see: cf4 screen w2 T-1", "idle");
    localStorage.setItem("cf4.layout.col.board", "hidden");
    localStorage.setItem("cf4.layout.board.groups.p", JSON.stringify(["worker"]));
    const page = await app(board([member("chief", { role: "chief" }), lost, other], [...tasks, task(2, "working", "w2")]));
    expect(texts(page, `${rail} .board-rail-report`)).toEqual([
      "@w1 · T-1 · Board link lost. Check this terminal.",
      `· 2 need attention: @w1: ${GAVE_UP}; @w2: notified, but no turn started`,
    ]);
    act(() => page.querySelector<HTMLButtonElement>(rail)?.click());
    expect(texts(page, `${band} .group-mark`)).toEqual(["2 need attention"]);
  });

  it.each([
    ["working", "working", ["1 working"]],
    ["just became idle; waiting to settle", "idle", []],
    ["you are typing in the terminal", "idle", []],
    ["harness stopped reporting status; see: cf4 screen w1 T-1", "idle", []],
  ] as const)("stays quiet over a live pane held for \"%s\"", async (held, state, marks) => {
    localStorage.setItem("cf4.layout.col.board", "hidden");
    localStorage.setItem("cf4.layout.board.groups.p", JSON.stringify(["worker"]));
    const page = await app(board([member("chief", { role: "chief" }), live("w1", held, state)], tasks));
    expect(text(page.querySelector(rail))).toBe("Board");
    expect(page.querySelector(".board-rail-report")).toBeNull();
    act(() => page.querySelector<HTMLButtonElement>(rail)?.click());
    expect(texts(page, `${band} .group-mark`)).toEqual(marks);
    expect(page.querySelector("[data-mark='attention']")).toBeNull();
  });
});

describe("the line that several members share (BUC-A2)", () => {
  const bridge: Bridge = { request: async () => ({ kind: "ok" }), onEvent: () => () => undefined };
  const nothing = () => undefined;
  const actions: BoardActions = { shown: [], onShowTerminal: nothing, onHideTerminal: nothing, onOpenTask: nothing, onOpenStack: nothing, onInbox: nothing, onChanged: nothing };
  const drawn = (element: ReactElement) => new DOMParser().parseFromString(`<!doctype html><body>${renderToStaticMarkup(element)}</body>`, "text/html");
  const page = (members: MemberView[], tasks: TaskView[]) => drawn(<BoardPage bridge={bridge} board={board(members, tasks)} actions={actions} />);
  /** A group's rows under its head, each with the cards in it. */
  const rows = (doc: Document, group: string) =>
    [...doc.querySelectorAll(`tbody[data-group='${group}'] tr:not(.group-head)`)].map((row) => [
      row.getAttribute("data-member") ?? text(row.querySelector(".row-name")),
      texts(row, ".card-number"),
    ]);
  const designer = (name: string, tier: NonNullable<MemberView["tier"]> = "standard") => member(name, { role: "designer", tier });
  const routed = (n: number, role: MemberView["role"], tier: NonNullable<MemberView["tier"]>) => task(n, "lined", null, { routed: { role, tier, asked: null } });

  it("puts a routed task for shared Image designers above them in their tier queue, whichever is listed first", () => {
    const designers = [designer("d1", "complex"), designer("d2", "complex")];
    const tasks = [task(1, "working", "d1"), routed(2, "designer", "complex"), task(3, "lined", "d2")];
    const first = page([member("chief", { role: "chief" }), ...designers], tasks);
    expect(rows(first, "designer")).toEqual([["Complex image designers queue", ["T-2"]], ["d1", ["T-1"]], ["d2", ["T-3"]]]);
    const queue = first.querySelector("tr.shared-queue");
    expect(text(queue?.querySelector(".row-meta"))).toBe("First free of @d1, @d2");
    expect(text(queue?.querySelector("td[data-state='queued'] .card-mark"))).toBe("Queued for complex designer");
    // No member's row: no lamp, no terminal to show, nothing to start, and the band still counts its two members.
    expect(queue?.querySelector(".lamp, .row-tools, .card-terminal, button:not(.card)")).toBeNull();
    expect(text(first.querySelector("tbody[data-group='designer'] .group-count"))).toBe("2 members");
    expect(first.querySelector(".chief-lane .card")).toBeNull();
    const reversed = page([member("chief", { role: "chief" }), ...designers].reverse(), tasks);
    expect(rows(reversed, "designer")).toEqual([["Complex image designers queue", ["T-2"]], ["d2", ["T-3"]], ["d1", ["T-1"]]]);
  });

  it("keeps a lone holder's routed task on its row, and each shared tier's in that tier's line", () => {
    const one = page([designer("d1", "standard")], [routed(2, "designer", "standard")]);
    expect(one.querySelector("tr.shared-queue")).toBeNull();
    expect(rows(one, "designer")).toEqual([["d1", ["T-2"]]]);
    const workers = [member("w1", { tier: "light" }), member("w2", { tier: "light" }), member("w3", { tier: "complex" }), member("w4", { tier: "complex" }), member("w5", { tier: "critical" })];
    const tasks = [routed(1, "worker", "light"), routed(2, "worker", "complex"), routed(3, "worker", "critical"), task(4, "queued", "w2")];
    const expected = [["Complex workers queue", ["T-2"]], ["Light workers queue", ["T-1"]]];
    const members = (doc: Document) => rows(doc, "worker").slice(2).sort();
    const tiers = page(workers, tasks);
    expect(rows(tiers, "worker").slice(0, 2)).toEqual(expected);
    expect(members(tiers)).toEqual([["w1", []], ["w2", ["T-4"]], ["w3", []], ["w4", []], ["w5", ["T-3"]]]);
    const reversed = page([...workers].reverse(), tasks);
    expect(rows(reversed, "worker").slice(0, 2)).toEqual(expected);
    expect(members(reversed)).toEqual(members(tiers));
  });
});

describe("the arrow on a panel's fold (BUC-A3)", () => {
  const sheet = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../styles/shell.css"), "utf8");
  const LEFT = "M10 3 5 8l5 5";
  const turn = (way: string) => (way === "left" ? "right" : "left");
  const columns = (page: HTMLElement) => [...page.querySelectorAll<HTMLElement>(".workspace-col")].filter((one) => !one.hidden);
  const railed = (column: HTMLElement) => column.getAttribute("data-collapsed") === "true";
  /**
   * Each panel's arrow as it is seen: its path, turned half round where the stylesheet turns a
   * folded panel's (the two rules pinned below). Checked against where the panel is: an open
   * column's arrow points away from the open columns that are all on one side of it, a rail's
   * toward them.
   */
  function arrows(page: HTMLElement): Record<string, string> {
    const seen: Record<string, string> = {};
    const shown = columns(page);
    for (const button of page.querySelectorAll<HTMLElement>(".fold-icon")) {
      const column = button.closest<HTMLElement>(".workspace-col");
      if (column?.hidden) continue;
      const what = (button.getAttribute("aria-label") ?? "").replace(/^(Hide|Show) /, "");
      const path = button.querySelector("path")?.getAttribute("d") === LEFT ? "left" : "right";
      const folded = column ? railed(column) : page.querySelector(".shell")?.getAttribute("data-projects") === "hidden";
      expect(button.getAttribute("aria-label")).toBe(`${folded ? "Show" : "Hide"} ${what}`);
      seen[what] = folded ? turn(path) : path;
      if (!column) continue;
      const at = shown.indexOf(column);
      const openLeft = shown.slice(0, at).some((one) => !railed(one));
      const openRight = shown.slice(at + 1).some((one) => !railed(one));
      if (openLeft !== openRight) {
        const away = openLeft ? "right" : "left";
        expect(seen[what], `${what}, ${folded ? "railed" : "open"}`).toBe(folded ? turn(away) : away);
      }
    }
    return seen;
  }
  const team = (...more: MemberView[]) => board([member("chief", { role: "chief" }), ...more, member("w1")], [task(1, "working", "w1")]);
  const counsel = member("counsel1", { role: "counsel" });

  it("is turned by the stylesheet for a folded panel, which the arrows read here count on", () => {
    expect(sheet).toContain('.shell[data-projects="hidden"] .sidebar .fold-icon svg { transform: rotate(180deg); }');
    expect(sheet).toContain('.workspace-col[data-collapsed="true"] .col-head .fold-icon svg { transform: rotate(180deg); }');
  });

  it("keeps collapsed workspace rails constrained to one track, hides non-fold header controls, and stretches the rail button full height", () => {
    const compact = sheet.replace(/\s+/g, " ");
    const boardSheet = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../styles/board.css"), "utf8").replace(/\s+/g, " ");
    expect(compact).toMatch(/\.workspace-col \{[^}]*grid-template-columns: minmax\(0, 1fr\);/);
    expect(compact).toMatch(/\.workspace-col\[data-collapsed="true"\] \.col-head > :not\(\.fold-icon\)[^{]*\{ display: none; \}/);
    expect(compact).toMatch(
      /\.workspace-col\[data-collapsed="true"\] \.col-rail-label \{[^}]*width: 100%;[^}]*height: 100%;[^}]*text-align: end;/,
    );
    expect(compact).toMatch(
      /\.workspace-col\[data-collapsed="true"\] \.col-rail-label \{[^}]*justify-content: flex-end;/,
    );
    expect(compact).toMatch(
      /@media \(max-width: 760px\) \{[^}]*\.workspace-col\[data-collapsed="true"\] \.col-rail-label \{[^}]*writing-mode: horizontal-tb;[^}]*transform: none;[^}]*justify-content: center;[^}]*align-items: flex-start;/,
    );
    expect(boardSheet).toMatch(
      /@media \(max-width: 760px\) \{[^}]*\.board-col \.col-rail-label:has\(\.board-rail-report\) \{[^}]*writing-mode: horizontal-tb;[^}]*transform: none;[^}]*justify-content: center;[^}]*align-items: flex-start;/,
    );
  });

  it("points Projects and the Chief left and the Board right at the window's edges, open and folded", async () => {
    const page = await app(team());
    expect(arrows(page)).toEqual({ Projects: "left", Chief: "left", Board: "right" });
    press(page, "Hide Board");
    expect(arrows(page)).toEqual({ Projects: "left", Chief: "left", Board: "left" });
    press(page, "Show Board");
    press(page, "Hide Chief");
    expect(arrows(page)).toEqual({ Projects: "left", Chief: "right", Board: "right" });
    press(page, "Hide Projects");
    expect(arrows(page)).toEqual({ Projects: "right", Chief: "right", Board: "right" });
  });

  it("turns the Chief to the right once the Board is a rail beside it and Counsel is open", async () => {
    const page = await app(team(counsel));
    expect(arrows(page)).toEqual({ Projects: "left", Counsel: "left", Chief: "left", Board: "right" });
    press(page, "Hide Board");
    expect(arrows(page)).toEqual({ Projects: "left", Counsel: "left", Chief: "right", Board: "left" });
    press(page, "Hide Chief");
    expect(arrows(page)).toEqual({ Projects: "left", Counsel: "left", Chief: "left", Board: "left" });
    press(page, "Show Board");
    expect(arrows(page)).toEqual({ Projects: "left", Counsel: "left", Chief: "right", Board: "right" });
    press(page, "Hide Counsel");
    expect(arrows(page)).toEqual({ Projects: "left", Counsel: "right", Chief: "right", Board: "right" });
  });

  it("turns the Board to the left once Terminals are open at its right and the Chief is a rail", async () => {
    const page = await app(team());
    press(page, "Show @w1's terminal");
    expect(columns(page).map((one) => [one.getAttribute("data-column"), railed(one)])).toEqual([["chief", false], ["board", false], ["terminals", false]]);
    expect(arrows(page)).toEqual({ Projects: "left", Chief: "left", Board: "right", Terminals: "right" });
    press(page, "Hide Chief");
    expect(arrows(page)).toEqual({ Projects: "left", Chief: "right", Board: "left", Terminals: "right" });
    press(page, "Hide Terminals");
    expect(arrows(page)).toEqual({ Projects: "left", Chief: "right", Board: "right", Terminals: "left" });
  });

  /** The app in a window whose columns have this much room: measured once, as it is drawn. */
  async function narrow(room: number) {
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      return new DOMRect(0, 0, this.classList.contains("main") ? room : 0, 0);
    });
    const page = await app(team(counsel));
    const auto = () => columns(page).filter((one) => one.getAttribute("data-autorailed") === "true").map((one) => one.getAttribute("data-column"));
    return { page, auto };
  }

  it("follows a narrow window's own rails of Counsel and the Chief, which no fold of the person's made", async () => {
    const { page, auto } = await narrow(700);
    expect(auto()).toEqual(["counsel"]);
    expect(arrows(page)).toEqual({ Projects: "left", Counsel: "right", Chief: "left", Board: "right" });
    press(page, "Show Counsel");
    expect(auto()).toEqual(["chief"]);
    expect(arrows(page)).toEqual({ Projects: "left", Counsel: "left", Chief: "right", Board: "right" });
    expect(Object.keys(localStorage).filter((key) => key.startsWith("cf4.layout.col."))).toEqual([]);
  });

  it("follows a narrower window's own rail of the Board, at the right of the one column it leaves open", async () => {
    const { page, auto } = await narrow(420);
    expect(auto()).toEqual(["counsel", "chief"]);
    expect(arrows(page)).toEqual({ Projects: "left", Counsel: "right", Chief: "right", Board: "right" });
    press(page, "Show Chief");
    expect(auto()).toEqual(["counsel", "board"]);
    expect(arrows(page)).toEqual({ Projects: "left", Counsel: "right", Chief: "left", Board: "left" });
    expect(Object.keys(localStorage).filter((key) => key.startsWith("cf4.layout.col."))).toEqual([]);
  });
});
