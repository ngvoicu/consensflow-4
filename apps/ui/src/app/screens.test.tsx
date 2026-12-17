// @vitest-environment jsdom
// The screens as they are drawn from a board: what is on them, and what is not. Drawn to
// markup and read back, so nothing here presses a button; what a press does is the host's,
// and is tested there.

import type { ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardView } from "../bindings/BoardView";
import type { MessageView } from "../bindings/MessageView";
import type { MemberView } from "../bindings/MemberView";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
import { type BoardActions, BoardPage } from "./Board";
import { InboxDialog, StackDialog } from "./Dialogs";
import { DescribeDialog, NewProjectDialog, ProjectSettingsDialog, RemoveProjectDialog, RenameDialog, MemberFields, RoleAndTier } from "./ProjectDialogs";
import { HIRED_AS_ADVISOR_TIP } from "./projectForms";
import { CounselColumn } from "./CounselColumn";
import { ProjectMenu } from "./ProjectMenu";
import { TerminalCard } from "./TerminalCard";
import { TerminalsColumn } from "./TerminalsColumn";
import { TaskDrawer } from "./TaskDrawer";

const bridge: Bridge = { request: async () => ({ kind: "ok" }), onEvent: () => () => undefined };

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
  stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, atRest: false, note: null, backupOf: null, terminals: [],
  tier: over.role === "chief" || over.role === "lead" ? null : "standard",
  ...over,
});
const chief = (over: Partial<MemberView> = {}) => member("chief", { role: "chief", harness: "claude", model: "opus", ...over });
const task = (n: number, state: TaskState, assignee: string | null, over: Partial<TaskView> = {}): TaskView => ({
  id: `T-${n}`,
  title: `task ${n}`,
  brief: `brief ${n}`,
  state,
  assignee,
  result: null,
  changedAtMs: 0,
  checked: null,
  routed: null,
  ...over,
});
const board = (members: MemberView[], tasks: TaskView[] = [], unreadForYou = 0): BoardView => ({ project: { slug: "p", name: "p", dir: "/p", description: null, paused: false }, members, tasks, unreadForYou, change: 1 });

const nothing = () => undefined;
const actions = (shown: string[] = []): BoardActions => ({ shown, onShowTerminal: nothing, onHideTerminal: nothing, onOpenTask: nothing, onOpenStack: nothing, onInbox: nothing, onChanged: nothing });

/** The markup as a page, to ask it questions. */
function drawn(element: ReactElement): Document {
  return new DOMParser().parseFromString(`<!doctype html><body>${renderToStaticMarkup(element)}</body>`, "text/html");
}
const text = (node: Element | null | undefined) => (node?.textContent ?? "").replace(/\s+/g, " ").trim();
const texts = (page: Document, selector: string) => [...page.querySelectorAll(selector)].map(text);

afterEach(() => {
  localStorage.clear();
});

describe("the board", () => {
  it("has a column for each state, after the staff's", () => {
    const page = drawn(<BoardPage bridge={bridge} board={board([chief(), member("w1")])} actions={actions()} />);
    expect(texts(page, ".kanban thead th")).toEqual(["Team", "Backlog", "Queued", "Working", "Waiting", "Done", "Finished"]);
  });

  it("has a permanent top Chief lane when a Chief is staffed, and a row for each worker under its role band", () => {
    const page = drawn(<BoardPage bridge={bridge} board={board([chief(), member("w1"), member("w2", { harness: "pi", model: null })])} actions={actions()} />);
    expect(text(page.querySelector(".group-name"))).toBe("Workers");
    expect(text(page.querySelector(".group-count"))).toBe("2 members");
    expect(texts(page, "tr[data-role='worker'] .row-name")).toEqual(["@w1", "@w2"]);
    expect(texts(page, "tr[data-role='worker'] .row-meta")).toEqual(["standard worker · Codex · small", "standard worker · Pi"]);
    expect(text(page.querySelector("tr[data-role='chief'] .row-name"))).toBe("Chief of Staff");
    expect([...page.querySelectorAll("tr[data-role='worker']")].map((row) => row.getAttribute("data-shade"))).toEqual(["odd", "even"]);
  });

  it("says one member of one", () => {
    const page = drawn(<BoardPage bridge={bridge} board={board([member("w1")])} actions={actions()} />);
    expect(text(page.querySelector(".group-count"))).toBe("1 member");
  });

  it("groups distinct roles into separate bands (Leads first) with independent folding and backup badges", () => {
    const team = [
      member("d1", { role: "designer", tier: null }),
      member("w-light", { role: "worker", tier: "light" }),
      member("w-crit-bk", { role: "worker", tier: "critical", backupOf: "w-crit" }),
      member("w-crit", { role: "worker", tier: "critical" }),
      member("lead1", { role: "lead", tier: null }),
      member("r1", { role: "reviewer", tier: "complex" }),
    ];
    const page = drawn(<BoardPage bridge={bridge} board={board([chief(), ...team])} actions={actions()} />);
    expect(texts(page, ".group-name")).toEqual(["Leads", "Workers", "Reviewers", "Image designers"]);
    // Workers ordered critical, then its backup paired right under it, then light.
    expect(texts(page, "tbody[data-group='worker'] tr[data-member] .row-name")).toEqual(["@w-crit", "@w-crit-bk", "@w-light"]);
    expect(text(page.querySelector("tr[data-member='w-crit-bk'] .row-meta"))).toContain("backup of @w-crit");
    expect(page.querySelector("tr[data-member='lead1']")?.getAttribute("data-lead-index")).toBeNull();
    // Folding only the Workers band keeps Leads/Reviewers/Image designers open.
    localStorage.setItem("cf4.layout.board.groups.p", JSON.stringify(["worker"]));
    const foldedPage = drawn(<BoardPage bridge={bridge} board={board([chief(), ...team])} actions={actions()} />);
    expect(foldedPage.querySelector("tbody[data-group='worker'] .fold-group")?.getAttribute("aria-expanded")).toBe("false");
    expect(foldedPage.querySelectorAll("tbody[data-group='worker'] tr[data-member]")).toHaveLength(0);
    expect(foldedPage.querySelectorAll("tbody[data-group='reviewer'] tr[data-member]")).toHaveLength(1);
    expect(foldedPage.querySelector("tbody[data-group='reviewer'] .fold-group")?.getAttribute("aria-expanded")).toBe("true");
  });

  it("holds Architects and members hired as Advisors in one Architects / Advisors band, with tasks routed by either word in its lines", () => {
    const team = [
      chief(),
      member("r1", { role: "reviewer" }),
      member("ar1", { role: "architect" }),
      member("ad1", { role: "advisor" }),
      member("ad2", { role: "architect", storedRole: "advisor", tier: "light" }),
    ];
    const held = { slotWait: { reason: "rulesConflict" } } as const;
    const tasks = [
      task(1, "lined", null, { routed: { role: "architect", tier: "standard", asked: null }, ...held }),
      task(2, "lined", null, { routed: { role: "advisor", tier: "standard", asked: null }, ...held }),
      task(3, "lined", null, { routed: { role: "architect", tier: "light", asked: null, storedRole: "advisor" }, ...held }),
      task(4, "working", "ad1"),
    ];
    const page = drawn(<BoardPage bridge={bridge} board={board(team, tasks)} actions={actions()} />);
    // One band for the role, named in full in the plural; no band, row or accent of an Advisor's own.
    expect(texts(page, ".group-name")).toEqual(["Architects / Advisors", "Reviewers"]);
    expect(text(page.querySelector("tbody[data-group='architect'] .group-count"))).toBe("3 members");
    expect(page.querySelector("[data-group='advisor'], [data-role='advisor']")).toBeNull();
    expect(texts(page, "tbody[data-group='architect'] tr[data-member] .row-name")).toEqual(["@ar1", "@ad1", "@ad2"]);
    expect(texts(page, "tbody[data-group='architect'] tr[data-member] .row-meta")).toEqual([
      "standard architect / advisor · Codex · small",
      "standard architect / advisor · Codex · small",
      "light architect / advisor · Codex · small",
    ]);
    // What a member was hired as is its row's tip alone: read, never pressed.
    const tips = [...page.querySelectorAll("tbody[data-group='architect'] tr[data-member] .row-meta")].map((one) => one.getAttribute("title"));
    expect(tips).toEqual([null, HIRED_AS_ADVISOR_TIP, HIRED_AS_ADVISOR_TIP]);

    // Both standard tasks wait in the one line the two standard members share; the light one on its lone holder's row.
    const line = page.querySelector("tbody[data-group='architect'] tr.shared-queue")!;
    expect(text(line.querySelector(".row-name"))).toBe("Standard architects / advisors queue");
    expect(texts(page, "tbody[data-group='architect'] tr.shared-queue .card-number")).toEqual(["T-1", "T-2"]);
    expect(text(page.querySelector("tr[data-member='ad2'] .card[data-state='lined'] .card-number"))).toBe("T-3");
    // Each says it is held, and by what, in the same words; the rules themselves are nowhere on the board.
    const waiting = [...page.querySelectorAll("tbody[data-group='architect'] .card[data-state='lined']")];
    expect(waiting).toHaveLength(3);
    for (const card of waiting) {
      expect(text(card.querySelector(".card-resting"))).toBe("Held · Architect / Advisor rules conflict");
    }
    // Where it waits is said by the role's own word, a route kept as advisor too; the hold is the line under it.
    expect(texts(page, "tbody[data-group='architect'] tr.shared-queue .card-mark")).toEqual(Array(2).fill("Queued for standard architectHeld · Architect / Advisor rules conflict"));
    // A task under way is not held by it.
    expect(page.querySelector("tr[data-member='ad1'] .card[data-state='working'] .card-resting")).toBeNull();
  });

  it("puts a task nobody holds on the Chief's row, and each worker's tasks in its own row's columns", () => {
    const tasks = [task(1, "backlog", null), task(2, "working", "w1"), task(3, "done", "w1", { result: "3 tests added" })];
    const page = drawn(<BoardPage bridge={bridge} board={board([chief(), member("w1")], tasks)} actions={actions()} />);
    const chiefRow = page.querySelector("tr[data-role='chief']");
    expect(text(chiefRow?.querySelector(".row-name"))).toBe("Chief of Staff");
    expect(text(chiefRow?.querySelector("td[data-state='backlog'] .card"))).toBe("T-1task 1unassigned");
    const row = page.querySelector("tr[data-member='w1']");
    expect(text(row?.querySelector("td[data-state='working'] .card-number"))).toBe("T-2");
    expect(row?.querySelector("td[data-state='working'] .card")?.getAttribute("data-state")).toBe("working");
    // A task somebody holds says no more of where: its worker works in the project's folder.
    expect(row?.querySelector("td[data-state='working'] .card-route")).toBeNull();
    // The result is on the card when the task is done.
    expect(text(row?.querySelector("td[data-state='done'] .card-result"))).toBe("3 tests added");
    expect(row?.querySelectorAll("td[data-state='backlog'] .card")).toHaveLength(0);
  });

  it("shows unmet needs across lanes, including done and missing tasks, without repeating a continuation", () => {
    const tasks = [
      task(1, "working", "w1"),
      task(2, "done", "w1"),
      task(3, "finished", "w1"),
      task(4, "checked", "w1"),
      task(5, "lined", "w2", { needs: ["T-1", "T-2", "T-3", "T-4"], continueFrom: "T-1" }),
      task(6, "backlog", null, { needs: ["T-7"] }),
      task(8, "lined", null, { needs: ["T-3", "T-4"], routed: { role: "worker", tier: "standard", asked: null }, continueFrom: "T-3" }),
    ];
    const page = drawn(<BoardPage bridge={bridge} board={board([chief(), member("w1"), member("w2")], tasks)} actions={actions()} />);
    expect(texts(page, ".chief-lane .card-needs")).toEqual(["needs T-7"]);
    expect(texts(page, "tr[data-member='w2'] .card-needs")).toEqual(["needs T-1, T-2"]);
    expect(texts(page, "tr[data-member='w2'] .card-mark")).toEqual(["Queued for @w2"]);
    // Two members hold the slot: its line is known before an assignee is picked, and is neither's row. Both needs are satisfied.
    expect(texts(page, "tr.shared-queue .card[data-state='lined'] .card-mark")).toEqual(["Queued for standard worker (after T-3)"]);
    expect(page.querySelector("tr[data-member='w1'] .card[data-state='lined']")).toBeNull();
    expect(page.querySelector("tr.shared-queue .card-needs")).toBeNull();
  });

  it("keeps a cancelled prerequisite visible on a crowded card and omits needs on all terminal cards", () => {
    const tasks = [
      task(1, "cancelled", "w1", { needs: ["T-8"] }),
      task(2, "finished", "w1", { needs: ["T-8"] }),
      task(3, "checked", "w1", { needs: ["T-8"] }),
      task(4, "lined", "w1", { needs: ["T-5", "T-6", "T-7", "T-1"], continueFrom: "T-7" }),
    ];
    const page = drawn(<BoardPage bridge={bridge} board={board([member("w1")], tasks)} actions={actions()} />);
    expect(page.querySelectorAll("td[data-state='finished'] .card")).toHaveLength(3);
    expect(page.querySelector("td[data-state='finished'] .card-needs")).toBeNull();
    expect(texts(page, "td[data-state='queued'] .card-needs")).toEqual(["needs T-1 (cancelled), T-5 +2"]);
    expect(text(page.querySelector("td[data-state='queued'] .card-mark"))).toBe("Queued for @w1 (after T-7)");
  });

  it("badges a partial or blocked outcome beside the card's state or result, and says nothing of a success (TO-03)", () => {
    const tasks = [
      task(1, "finished", "w1", { outcome: "partial" }),
      task(2, "checked", "w1", { outcome: "blocked" }),
      task(3, "done", "w1", { outcome: "blocked", result: "push refused" }),
      task(4, "finished", "w2", { outcome: "success" }),
      task(5, "finished", "w2"),
      task(6, "checked", "w2", { outcome: "success" }),
      task(7, "done", "w2", { result: "3 tests added" }),
      task(8, "finished", "lead1", { outcome: "partial" }),
      task(9, "done", "lead1", { outcome: "partial" }),
    ];
    const team = [member("lead1", { role: "lead" }), member("w1"), member("w2")];
    const page = drawn(<BoardPage bridge={bridge} board={board(team, tasks)} actions={actions()} />);
    const card = (id: string) => [...page.querySelectorAll(".card")].find((one) => text(one.querySelector(".card-number")) === id)!;
    const badge = (id: string) => card(id).querySelector(".outcome-badge");

    expect(tasks.map((one) => badge(one.id)?.getAttribute("data-outcome") ?? null)).toEqual([
      "partial", "blocked", "blocked", null, null, null, null, "partial", "partial",
    ]);
    // A worker's finished task has no mark of its own: the badge alone stands there.
    expect(text(card("T-1").querySelector(".card-mark"))).toBe("Outcome: Partial");
    expect(text(card("T-2").querySelector(".card-mark"))).toBe("Checked by Chief Outcome: Blocked");
    expect(text(card("T-8").querySelector(".card-mark"))).toBe("Finished by lead Outcome: Partial");
    // Done, it heads the result it was said of, and no mark is added.
    expect(text(card("T-3").querySelector(".card-result"))).toBe("Outcome: Blocked push refused");
    expect(text(card("T-9").querySelector(".card-result"))).toBe("Outcome: Partial Done");
    expect(card("T-3").querySelector(".card-mark")).toBeNull();
    // A success, said or not, is drawn as it always was.
    expect(page.querySelector("tr[data-member='w2'] .outcome-badge")).toBeNull();
    expect(card("T-4").querySelector(".card-mark")).toBeNull();
    expect(card("T-5").querySelector(".card-mark")).toBeNull();
    expect(text(card("T-6").querySelector(".card-mark"))).toBe("Checked by Chief");
    expect(text(card("T-7").querySelector(".card-result"))).toBe("3 tests added");
  });

  it("shows a partial or blocked prerequisite as an unmet need on its dependent's card, with how it came out (TO-03)", () => {
    const tasks = [
      task(1, "finished", "w1", { outcome: "partial" }),
      task(2, "checked", "w1", { outcome: "blocked" }),
      task(3, "finished", "w1", { outcome: "success" }),
      task(4, "lined", "w2", { needs: ["T-1", "T-2", "T-3"] }),
      // Shortened, what holds it stays in view ahead of what it only waits for.
      task(5, "lined", "w2", { needs: ["T-6", "T-7", "T-8", "T-2"] }),
    ];
    const page = drawn(<BoardPage bridge={bridge} board={board([member("w1"), member("w2")], tasks)} actions={actions()} />);
    expect(texts(page, "tr[data-member='w2'] .card-needs")).toEqual(["needs T-1 (partial), T-2 (blocked)", "needs T-2 (blocked), T-6 +2"]);
    expect([...page.querySelectorAll(".card-needs [data-held]")].map((need) => need.getAttribute("data-held"))).toEqual(["partial", "blocked", "blocked"]);
  });

  it("counts a stack's partial and blocked tasks on its tile, and nothing where all came out well (TO-03)", () => {
    const tasks = [
      task(1, "finished", "w1", { outcome: "blocked" }),
      task(2, "finished", "w1", { outcome: "partial" }),
      task(3, "checked", "w1", { outcome: "blocked" }),
      task(4, "finished", "w1", { outcome: "success" }),
      ...[5, 6, 7, 8].map((n) => task(n, "finished", "w2")),
    ];
    const page = drawn(<BoardPage bridge={bridge} board={board([member("w1"), member("w2")], tasks)} actions={actions()} />);
    expect(text(page.querySelector("tr[data-member='w1'] .stack"))).toBe("4tasks: open the list, 2 blocked, 1 partial");
    expect(texts(page, "tr[data-member='w1'] .stack .outcome-badge")).toEqual([", 2 blocked", ", 1 partial"]);
    expect(page.querySelector("tr[data-member='w2'] .stack .outcome-badge")).toBeNull();
    // Opened, each of its cards has its own badge.
    const list = drawn(<StackDialog title="Finished · @w1" tasks={tasks.slice(0, 4)} onOpen={nothing} onClose={nothing} />);
    expect(texts(list, ".stack-cards .outcome-badge")).toEqual(["Outcome: Blocked", "Outcome: Partial", "Outcome: Blocked"]);
  });

  it("makes one stack of a crowded cell, with how many", () => {
    const tasks = [1, 2, 3, 4, 5].map((n) => task(n, "finished", "w1"));
    const page = drawn(<BoardPage bridge={bridge} board={board([member("w1")], tasks)} actions={actions()} />);
    const cell = page.querySelector("tr[data-member='w1'] td[data-state='finished']");
    expect(cell?.querySelectorAll(".card")).toHaveLength(0);
    expect(text(cell?.querySelector(".stack-count"))).toBe("5");
  });

  it("says whose a lead's feature's state is: finished by the lead, checked by the Chief, or sent back", () => {
    const lead = member("lead1", { role: "lead" });
    const page = drawn(
      <BoardPage
        bridge={bridge}
        board={board(
          [chief(), lead, member("w1")],
          [
            task(1, "checked", "lead1", { checked: { by: "chief", what: "read hello.txt: hi" } }),
            task(3, "finished", "lead1"),
            task(5, "reopened", "lead1"),
            task(2, "finished", "w1"),
          ],
        )}
        actions={actions()}
      />,
    );
    const markOf = (id: string) => {
      const card = [...page.querySelectorAll(".card")].find((one) => one.querySelector(".card-number")?.textContent === id);
      return card?.querySelector(".card-mark")?.textContent ?? null;
    };
    expect(markOf("T-1")).toBe("Checked by Chief");
    expect(markOf("T-3")).toBe("Finished by lead");
    expect(markOf("T-5")).toBe("Reopened");
    // A worker's accepted task is finished, and says nothing more.
    expect(markOf("T-2")).toBeNull();
    // Checked is shown with the finished, and a feature sent back with the work under way.
    const columnOf = (id: string) =>
      [...page.querySelectorAll("td[data-state]")].find((cell) => [...cell.querySelectorAll(".card-number")].some((n) => n.textContent === id))?.getAttribute("data-state");
    expect(columnOf("T-1")).toBe("finished");
    expect(columnOf("T-5")).toBe("working");
  });

  it("shows a question in a terminal apart from what was written to you, and no approval of the board's", () => {
    const blocked = member("w1", { running: true, status: { state: "blocked", kind: "permission", msg: "approve Bash: npm test" } });
    const page = drawn(<BoardPage bridge={bridge} board={{ ...board([chief(), blocked]), unreadForYou: 1 }} actions={actions()} />);
    expect([...page.querySelectorAll(".foryou .strip")].map((strip) => strip.getAttribute("data-kind"))).toEqual(["terminal", "question"]);
    expect(page.querySelector(".strip[data-kind='approval']")).toBeNull();
    expect(text(page.querySelector(".foryou-status"))).toBe("2 waiting");
  });

  it("says of a lead that it is a lead", () => {
    const page = drawn(<BoardPage bridge={bridge} board={board([chief(), member("lead1", { role: "lead" }), member("w1")])} actions={actions()} />);
    expect(texts(page, "tr[data-member] .row-meta")).toEqual(["lead · Codex · small", "standard worker · Codex · small"]);
    expect(page.querySelector("tr[data-member='lead1']")?.getAttribute("data-role")).toBe("lead");
  });

  it("offers to show a worker's terminal, or to hide the one that is shown", () => {
    const page = drawn(<BoardPage bridge={bridge} board={board([member("w1"), member("w2")])} actions={actions(["w2"])} />);
    expect(page.querySelector("tr[data-member='w1'] .row-tools button")?.getAttribute("aria-label")).toBe("Show @w1's terminal");
    expect(page.querySelector("tr[data-member='w2'] .row-tools button")?.getAttribute("aria-label")).toBe("Hide @w2's terminal");
  });

  it("says what each worker is doing, and of one with no terminal why", () => {
    const gone = "its terminal is gone while T-2 is under way; start it again with: cf4 team start w2";
    const members = [
      member("w1", { running: true, paneId: "p1", status: { state: "working", msg: "editing" }, held: "it is working", unread: 2 }),
      member("w2", { held: gone, off: "ended" }),
      member("w3", { stopped: true, off: "stopped" }),
      member("w4", { off: "ready" }),
    ];
    const tasks = [task(1, "working", "w1"), task(2, "working", "w2"), task(3, "working", "w3")];
    const page = drawn(<BoardPage bridge={bridge} board={board(members, tasks)} actions={actions()} />);
    const row = (name: string) => page.querySelector(`tr[data-member='${name}']`);
    expect(text(row("w1")?.querySelector(".row-status"))).toBe("Working: editing");
    expect(row("w1")?.querySelector(".lamp")?.getAttribute("data-state")).toBe("working");
    expect(text(row("w1")?.querySelector(".row-held"))).toBe("Held: it is working");
    expect(text(row("w1")?.querySelector(".row-unread"))).toBe("2 unread");
    // The board's own sentence, once, and the way on beside it.
    expect(text(row("w2")?.querySelector(".row-status"))).toBe("Terminal closed");
    expect(text(row("w2")?.querySelector(".row-held"))).toBe(gone);
    expect(text(row("w2"))).not.toContain("not running");
    expect(texts(page, "tr[data-member='w2'] .row-tools .quiet-button")).toEqual(["Start"]);
    // No note, no line for one.
    expect(row("w1")?.querySelector(".row-note")).toBeNull();
    expect(text(row("w3")?.querySelector(".row-status"))).toBe("Stopped");
    expect(texts(page, "tr[data-member='w3'] .row-tools .quiet-button")).toEqual(["Start"]);
    // A worker with no task has nothing to start.
    expect(text(row("w4")?.querySelector(".row-status"))).toBe("Ready");
    expect(texts(page, "tr[data-member='w4'] .row-tools .quiet-button")).toEqual([]);
    expect(texts(page, "tr[data-member='w1'] .row-tools .quiet-button")).toEqual([]);
  });

  it("says of a worker changed while its terminal runs what that terminal runs", () => {
    const changed = member("w1", { harness: "pi", model: "big", running: true, paneId: "p1", status: { state: "idle" }, startedOn: "codex (small)" });
    const page = drawn(<BoardPage bridge={bridge} board={board([changed, member("w2")], [task(1, "working", "w1")])} actions={actions()} />);
    const row = page.querySelector("tr[data-member='w1']");
    expect(text(row?.querySelector(".row-meta"))).toBe("standard worker · Pi · big (from next start)");
    expect(text(row?.querySelector(".row-runs"))).toBe("Running Codex · small");
    expect(text(row?.querySelector(".row-status"))).toBe("Idle");
    expect(page.querySelector("tr[data-member='w2'] .row-runs")).toBeNull();
  });

  it("folds the workers away when this browser kept it so, and says what in the fold needs the person", () => {
    localStorage.setItem("cf4.layout.board.groups.p", "folded");
    const members = [member("w1", { running: true, paneId: "p1", status: { state: "blocked", msg: "approve" } }), member("w2")];
    const page = drawn(<BoardPage bridge={bridge} board={board(members, [task(1, "working", "w1"), task(2, "done", "w2")])} actions={actions()} />);
    expect(page.querySelectorAll("tr[data-role='worker']")).toHaveLength(0);
    expect(page.querySelector(".fold-group")?.getAttribute("aria-expanded")).toBe("false");
    expect(texts(page, ".group-mark")).toEqual(["1 waiting", "1 done"]);
  });
});

describe("what waits for the person, over the board", () => {
  it("says so when nothing does and marks the bar neutral", () => {
    const page = drawn(<BoardPage bridge={bridge} board={board([chief()])} actions={actions()} />);
    expect(page.querySelector(".foryou")?.getAttribute("data-empty")).toBe("true");
    expect(text(page.querySelector(".foryou-status"))).toBe("Nothing waiting");
    expect(page.querySelectorAll(".strip")).toHaveLength(0);
  });

  it("names each member that waits in its terminal, with the way there, and what was written", () => {
    const members = [chief({ running: true, paneId: "p0", status: { state: "blocked", msg: "allow cf4?" } }), member("w1", { running: true, paneId: "p1", status: { state: "blocked" } })];
    const page = drawn(<BoardPage bridge={bridge} board={board(members, [task(4, "working", "w1")], 2)} actions={actions()} />);
    expect(page.querySelector(".foryou")?.getAttribute("data-empty")).toBeNull();
    expect(text(page.querySelector(".foryou-status"))).toBe("4 waiting");
    expect(texts(page, ".strip .strip-title")).toEqual([
      "The Chief of Staff waits for you in its terminal: allow cf4?",
      "@w1 waits for you in its terminal.",
      "2 unread messages in your board inbox.",
    ]);
    expect(texts(page, ".strip .strip-number")).toEqual(["Chief", "T-4", "2"]);
    // Each terminal's notice can be hidden (`m-4326`); the inbox's cannot.
    expect(texts(page, ".strip-actions button")).toEqual(["Show terminal", "×", "Show terminal", "×", "Read them"]);
    expect(texts(page, ".foryou-head button")).toEqual([]);
  });
});

describe("a terminal's card", () => {
  const card = (one: MemberView) => drawn(<TerminalCard bridge={bridge} project="p" member={one} since={1} lit={false} onKeys={nothing} onHide={nothing} onChanged={nothing} />);

  it("is the Chief's to type in, with no switch on it and no way to hide it", () => {
    const page = card(chief());
    expect(text(page.querySelector(".terminal-name"))).toBe("Chief of Staff");
    expect(page.querySelector("[role='switch']")).toBeNull();
    expect(page.querySelector(".terminal-head .icon-button")).toBeNull();
    expect(text(page.querySelector(".terminal-meta"))).toBe("Claude Code · opus");
  });

  it("gives a lead direct input with no switch on it and a Hide button when revealed", () => {
    const page = card(member("lead1", { role: "lead" }));
    expect(text(page.querySelector(".terminal-name"))).toBe("@lead1");
    expect(page.querySelector("[role='switch']")).toBeNull();
    expect(page.querySelector(".terminal-head .icon-button")?.getAttribute("aria-label")).toBe("Hide @lead1's terminal");
    expect(page.querySelector(".terminal-card")?.getAttribute("data-role")).toBe("lead");
  });

  it("shows stacked Counsels in CounselColumn with a vertical divider", () => {
    const page = drawn(
      <CounselColumn bridge={bridge} project="p" counsels={[member("counsel", { role: "counsel", tier: null }), member("counsel2", { role: "counsel", tier: null })]} since={1} lit={null} collapsed={false} autoRailed={false} reveal={null} onToggle={nothing} onFocusColumn={nothing} onLit={nothing} onChanged={nothing} />,
    );
    expect([...page.querySelectorAll(".terminal-card")].map((one) => one.getAttribute("data-member"))).toEqual(["counsel", "counsel2"]);
    expect(page.querySelectorAll(".counsel-divider")).toHaveLength(1);
  });

  it("hides non-revealed running Leads in TerminalsColumn without unmounting them", () => {
    const lead1 = member("lead1", { role: "lead", tier: null, paneId: "p-l1", running: true });
    const lead2 = member("lead2", { role: "lead", tier: null, paneId: "p-l2", running: true });
    const page = drawn(
      <TerminalsColumn
        bridge={bridge}
        board={board([chief(), lead1, lead2])}
        leads={[lead1, lead2]}
        shown={["lead1"]}
        workers={[]}
        open
        since={1}
        lit={null}
        collapsed={false}
        autoRailed={false}
        reveal={null}
        onToggle={nothing}
        onFocusColumn={nothing}
        onLit={nothing}
        onHide={nothing}
        onChanged={nothing}
      />,
    );
    expect(text(page.querySelector(".col-title"))).toBe("Terminals (1)");
    expect(page.querySelector(".terminal-card[data-member='lead1']")?.hasAttribute("hidden")).toBe(false);
    expect(page.querySelector(".terminal-card[data-member='lead2']")?.hasAttribute("hidden")).toBe(true);
  });

  it("takes direct input immediately for a worker without a read-only switch, and can be hidden", () => {
    const page = card(member("w1"));
    expect(page.querySelector(".typing-switch")).toBeNull();
    expect(page.querySelector("[role='switch']")).toBeNull();
    expect(page.querySelector(".terminal-card")?.hasAttribute("data-typing")).toBe(false);
    expect(page.querySelector(".terminal-head .icon-button")?.getAttribute("aria-label")).toBe("Hide @w1's terminal");
  });

  it("says of a member with no terminal what it waits for, and offers Start only where it would start", () => {
    const gone = "its terminal is gone while T-2 is under way; start it again with: cf4 team start w1";
    const lost = card(member("w1", { held: gone, off: "ended" }));
    expect(text(lost.querySelector(".terminal-off-what"))).toBe("Terminal closed.");
    expect(text(lost.querySelector(".terminal-off-why"))).toBe(gone);
    expect(texts(lost, ".terminal-off button")).toEqual(["Start"]);
    // Said once: the reason is not also a note in the card's head.
    expect(lost.querySelectorAll(".terminal-note")).toHaveLength(0);

    const stopped = card(member("w1", { stopped: true, off: "stopped" }));
    expect(text(stopped.querySelector(".terminal-off-what"))).toBe("Stopped.");
    expect(texts(stopped, ".terminal-off button")).toEqual(["Start"]);

    const free = card(member("w1", { off: "ready" }));
    expect(text(free.querySelector(".terminal-off-what"))).toBe("No active task.");
    expect(texts(free, ".terminal-off button")).toEqual([]);
    // No terminal, so nothing to stop — only History remains available.
    expect(texts(free, ".terminal-tools .quiet-button")).toEqual(["History"]);
  });

  it("hides individual Start buttons on Chief, Lead, and Worker terminals while the project is paused", () => {
    const pausedLead = member("lead1", { role: "lead", tier: null, off: "paused", held: "the project is paused; resume it with: cf4 project resume" });
    const pausedTerm = drawn(
      <TerminalsColumn
        bridge={bridge}
        board={{ ...board([chief(), pausedLead]), project: { slug: "p", name: "p", dir: "/p", description: null, paused: true } }}
        leads={[pausedLead]}
        shown={["lead1"]}
        workers={[]}
        open
        since={1}
        lit={null}
        collapsed={false}
        autoRailed={false}
        reveal={null}
        onToggle={nothing}
        onFocusColumn={nothing}
        onLit={nothing}
        onHide={nothing}
        onChanged={nothing}
      />,
    );
    expect(text(pausedTerm.querySelector(".terminal-off-what"))).toBe("Project paused.");
    expect(texts(pausedTerm, ".terminal-off button")).toEqual([]);

    const pausedChief = drawn(
      <TerminalCard
        bridge={bridge}
        project="p"
        paused
        member={chief({ off: "paused", held: "the project is paused; resume it with: cf4 project resume" })}
        since={1}
        lit={false}
        onKeys={nothing}
        onChanged={nothing}
      />,
    );
    expect(text(pausedChief.querySelector(".terminal-off-what"))).toBe("Project paused.");
    expect(texts(pausedChief, ".terminal-off button")).toEqual([]);

    // Unpaused coordinator without stop or error does not show a stray Start button either.
    const startingChief = drawn(
      <TerminalCard bridge={bridge} project="p" paused={false} member={chief()} since={1} lit={false} onKeys={nothing} onChanged={nothing} />,
    );
    expect(texts(startingChief, ".terminal-off button")).toEqual([]);

    // Unpaused coordinator that was explicitly stopped or failed to start still exposes recovery Start.
    const stoppedChief = drawn(
      <TerminalCard
        bridge={bridge}
        project="p"
        paused={false}
        member={chief({ stopped: true, off: "stopped" })}
        since={1}
        lit={false}
        onKeys={nothing}
        onChanged={nothing}
      />,
    );
    expect(texts(stoppedChief, ".terminal-off button")).toEqual(["Start"]);
  });

  it("is lit when it is the one typed into", () => {
    const page = drawn(<TerminalCard bridge={bridge} project="p" member={chief()} since={1} lit onKeys={nothing} onHide={nothing} onChanged={nothing} />);
    expect(page.querySelector(".terminal-card")?.getAttribute("data-focused")).toBe("true");
  });
});

describe("a task's drawer", () => {
  const drawer = (one: TaskView, members: MemberView[] = [chief(), member("w1"), member("w2")]) => drawn(<TaskDrawer bridge={bridge} board={board(members, [one])} task={one} onClose={nothing} onChanged={nothing} />);

  it("shows a lead's checked feature with what the Chief verified, and offers no accept", () => {
    const page = drawer(task(1, "checked", "lead1", { result: "hello.txt holds hi", checked: { by: "chief", what: "read hello.txt: 2 bytes, hi" } }), [chief(), member("lead1", { role: "lead" })]);
    expect(text(page.querySelector(".drawer-meta"))).toContain("Checked by Chief");
    expect(text(page.querySelector("[data-section='checked'] .drawer-text"))).toBe("read hello.txt: 2 bytes, hi");
    expect(page.querySelector("[data-accept]")).toBeNull();
    const finished = drawer(task(3, "finished", "lead1"), [chief(), member("lead1", { role: "lead" })]);
    expect(text(finished.querySelector(".drawer-meta"))).toContain("Finished by lead");
  });

  it("omits Record what you verified and Send it back to @lead forms on a lead's finished feature", () => {
    const finished = drawer(task(1, "finished", "lead1", { result: "hello.txt holds hi" }), [member("lead1", { role: "lead" }), member("w1")]);
    // The discussion loads in place between the brief and result.
    expect(texts(finished, ".drawer-body .drawer-section-head")).toEqual(["Brief", "Discussion", "Result"]);
    expect(finished.querySelector("[role='tablist']")).toBeNull();
    expect(finished.querySelector("[data-section='discussion']")?.getAttribute("aria-busy")).toBe("true");
    expect(finished.querySelector("[data-section='check']")).toBeNull();
    expect(finished.querySelector("[data-section='rework']")).toBeNull();
    // A worker's accepted task offers neither as well.
    const accepted = drawer(task(2, "finished", "w1"), [member("lead1", { role: "lead" }), member("w1")]);
    expect(accepted.querySelector("[data-section='check']")).toBeNull();
    expect(accepted.querySelector("[data-section='rework']")).toBeNull();
  });

  it("says how the task stands and who holds it", () => {
    const page = drawer(task(3, "working", "w1"));
    expect(text(page.querySelector(".drawer-title"))).toBe("T-3task 3");
    expect(text(page.querySelector(".drawer-meta"))).toBe("Working · assigned to @w1 (Codex)");
    expect(page.querySelector(".drawer")?.getAttribute("data-state")).toBe("working");
    // Its head: how wide it is, Close, and its holder's History (no terminal to show without a dock).
    expect(texts(page, ".drawer-top button")).toEqual(["Wide view", "Close", "History", "Cancel task"]);
  });

  it("offers a done task's result to be accepted, or the task to be sent back", () => {
    const page = drawer(task(3, "done", "w1", { result: "done it" }));
    expect(texts(page, ".drawer-top .primary-button")).toEqual(["Accept its result"]);
    // The work is in the project's folder already: the board shows no changes of its own.
    expect(text(page.querySelector(".drawer-top .drawer-hint"))).toContain("changes nothing there");
    expect(page.querySelector("[data-section='changes']")).toBeNull();
    expect(texts(page, "[data-section='rework'] button")).toEqual(["Send it back"]);
    expect(page.querySelector("[data-section='rework'] button")?.hasAttribute("disabled")).toBe(true);
    expect(text(page.querySelector("[data-section='result'] .drawer-text"))).toBe("done it");
  });

  it("offers a task nobody holds to be given to a worker, and never to the Chief or a lead", () => {
    const page = drawer(task(1, "backlog", null), [chief(), member("lead1", { role: "lead" }), member("w1"), member("w2")]);
    expect(texts(page, ".drawer-actions option")).toEqual(["@w1 · Codex", "@w2 · Codex"]);
    expect(texts(page, ".drawer-actions .primary-button")).toEqual(["Give it to this worker"]);
    expect(text(page.querySelector(".drawer-meta"))).toBe("Backlog · unassigned");
  });

  it("offers only Cancel task on a task under way, and only Delete task on a finished one", () => {
    expect(texts(drawer(task(2, "working", "w1")), ".drawer button")).toEqual(["Wide view", "Close", "History", "Cancel task"]);
    expect(texts(drawer(task(2, "finished", "w1")), ".drawer button")).toEqual(["Wide view", "Close", "History", "Delete task"]);
    // Nobody holds it: no History either.
    expect(texts(drawer(task(2, "backlog", null)), ".drawer-top button")).toEqual(["Wide view", "Close", "Give it to this worker", "Cancel task"]);
  });
});

describe("what the board says of a member", () => {
  it("shows what the board says of a member on its row, as it stands", () => {
    // What was done about what a member's earlier terminal left running is said on the
    // member's line. The window showed why a member was held, and never this: pressed in the
    // window, Resume ended a worker's old command and said so only on the command line.
    const said = "left running by an earlier terminal of its, or by something that terminal had started, and left alone: sleep (pid 94104)";
    const members = [member("w1", { running: true, paneId: "p1", status: { state: "working" }, note: said }), member("w2")];
    const page = drawn(<BoardPage bridge={bridge} board={board(members, [task(1, "working", "w1")])} actions={actions()} />);
    const note = page.querySelector("tr[data-member='w1'] .row-note");
    expect(text(note?.querySelector(".row-note-text"))).toBe(said);
    expect(note?.querySelector("button.note-dismiss")?.getAttribute("aria-label")).toBe("Dismiss note for @w1");
    expect(note?.getAttribute("role")).toBe("note");
    expect(page.querySelector("tr[data-member='w2'] .row-note")).toBeNull();
  });
});

describe("what was written to the person", () => {
  const message = (id: string, kind: MessageView["kind"], body: string): MessageView => ({ id, from: "chief", fromRole: "chief", to: "you", taskId: "T-1", kind, body, replyTo: null, createdAtMs: 0 });

  it("offers Answer and Dismiss only for open personal questions, even when a closed one is shown once", () => {
    const messages = [
      message("m-1", "question", "which?"),
      { ...message("m-2", "question", "when?"), readAtMs: 0 },
      message("m-3", "note", "fyi"),
      { ...message("m-4", "question", "whose?"), to: "chief" },
    ];
    const page = drawn(
      <InboxDialog bridge={bridge} shown={{ project: "p", reading: false, messages, problem: null }} canDismiss={() => true} onChanged={nothing} onClose={nothing} />,
    );
    const strips = [...page.querySelectorAll(".strip")];
    expect(strips.map((strip) => strip.getAttribute("data-kind"))).toEqual(["question", "question", "note", "question"]);
    expect(strips[0]?.querySelector("input")?.getAttribute("aria-label")).toBe("Your answer to m-1");
    expect(texts(page, ".strip button")).toEqual(["Answer", "Dismiss"]);
    expect(strips[1]?.querySelector("form")).toBeNull();
    expect(strips[2]?.querySelector("form")).toBeNull();
    expect(strips[3]?.querySelector("form")).toBeNull();
    expect(text(strips[0]?.querySelector(".strip-route"))).toBe("question from chief · T-1");
  });

  it("lists a stack's tasks as the board's own cards", () => {
    const page = drawn(<StackDialog title="Finished · @w1" tasks={[task(5, "finished", "w1"), task(4, "finished", "w1")]} onOpen={nothing} onClose={nothing} />);
    expect(text(page.querySelector("h2"))).toBe("2 tasks: Finished · @w1");
    expect(texts(page, ".card-number")).toEqual(["T-5", "T-4"]);
  });
});

describe("a project's menu and its dialogs", () => {
  const project = { slug: "demo", name: "The demo", dir: "/work/demo", description: "what it is for", paused: false };

  it("offers Rename, Description and Project settings, as a menu named for the project", () => {
    const page = drawn(<ProjectMenu name="The demo" at={{ x: 10, y: 20 }} onChoose={nothing} onClose={nothing} />);
    const menu = page.querySelector("[role='menu']");
    expect(menu?.getAttribute("aria-label")).toBe("The demo");
    expect(texts(page, "[role='menuitem']")).toEqual(["Rename…", "Description…", "Project settings…", "Remove project…"]);
  });

  it("opens Rename on the name the project has, which may not be left empty", () => {
    const page = drawn(<RenameDialog bridge={bridge} project={project} onSaid={nothing} onClose={nothing} />);
    expect(text(page.querySelector("h2"))).toBe("Rename project");
    const field = page.querySelector("input");
    expect(field?.getAttribute("value")).toBe("The demo");
    expect(field?.hasAttribute("required")).toBe(true);
    expect(field?.getAttribute("maxlength")).toBe("100");
    // The short name cf4 knows it by is said to stay.
    expect(text(page.querySelector(".dialog-help"))).toContain("For cf4 it stays demo.");
    expect(texts(page, ".dialog-actions button")).toEqual(["Cancel", "Rename"]);
  });

  it("opens Description on what was written, which may be left empty, and says no agent is told it", () => {
    const page = drawn(<DescribeDialog bridge={bridge} project={project} onSaid={nothing} onClose={nothing} />);
    const field = page.querySelector("input");
    expect(field?.getAttribute("value")).toBe("what it is for");
    expect(field?.hasAttribute("required")).toBe(false);
    expect(field?.getAttribute("maxlength")).toBe("200");
    expect(text(page.querySelector(".dialog-help"))).toContain("no agent is told it");
    const empty = drawn(<DescribeDialog bridge={bridge} project={{ ...project, description: null }} onSaid={nothing} onClose={nothing} />);
    expect(empty.querySelector("input")?.getAttribute("value")).toBe("");
  });

  it("shows Chief + Counsels in Leadership and Leads + taking roles in Team slots in Project settings", () => {
    const members = [member("w1", { args: ["-a", "never"] }), chief(), member("lead1", { role: "lead" }), member("w2", { harness: "pi", model: null, tier: "complex" })];
    const page = drawn(<ProjectSettingsDialog bridge={bridge} board={board(members)} onChanged={nothing} onClose={nothing} />);
    expect(page.querySelector("dialog.dialog-wide")).not.toBeNull();
    expect(text(page.querySelector("h2"))).toBe("Project settings");
    expect(texts(page, "legend")).toEqual(["Leadership", "Team slots", "Specs (Specmint)"]);
    // Only Chief and Counsels live in Leadership; Leads live in Team slots.
    expect([...page.querySelectorAll(".leader-card")].map((one) => one.getAttribute("data-member"))).toEqual(["chief"]);
    expect(page.querySelector(".leader-card[data-role='chief'] .slot-fire")).toBeNull();
    // Leads hold no tier: their section stands above the tier table, in no cell or column of it.
    expect(page.querySelector("td[aria-label='the lead slot'], table.slots [data-role='lead'], table.slots [colspan='4']")).toBeNull();
    expect(page.querySelector("div.slot-band[aria-label='the lead slot'] .slot-card[data-member='lead1']")).not.toBeNull();
    expect(text(page.querySelector("[aria-label='the lead slot'] .slot-band-title"))).toBe("Leads 1/5");
    expect(texts(page, "[aria-label='the lead slot'] button[aria-label^='Hire']")).toEqual(["+ Hire"]);
    expect(text(page.querySelector("[aria-label='the image designer slot'] .slot-band-title"))).toBe("image designer 0/1");
    expect(page.querySelector("td[aria-label='the image designer slot'], table.slots [data-role='designer']")).toBeNull();
    expect([...page.querySelectorAll(".slot-grid > *")].map((one) => one.getAttribute("data-role") ?? one.className)).toEqual(["lead", "slots-scroll", "designer"]);
    // The tier headings stand directly above Worker.
    expect(texts(page, "table.slots thead th")).toEqual(["Role", "critical", "complex", "standard", "light"]);
    expect(page.querySelector("table.slots tbody tr")?.getAttribute("data-role")).toBe("worker");
    expect(texts(page, "td[aria-label='the standard worker slot'] .slot-card .member-meta")).toEqual(["Codex · small · args: -a never", "ready"]);
    expect(texts(page, "td[aria-label='the complex worker slot'] .slot-card .member-meta")).toEqual(["Pi · default model", "ready"]);
    expect(page.querySelector("button[aria-label='Edit w1']")).not.toBeNull();
    expect(texts(page, ".leader-empty button")).toEqual(["Hire Counsel"]);
    expect([...page.querySelectorAll("button")].some((one) => one.textContent === "Add a worker" || one.textContent === "Suggest a team")).toBe(false);
    // Up to 3 Counsels are allowed: a third is still offered at two, and with 3 hired the Counsel empty well hides.
    const counsels = (count: number) =>
      drawn(
        <ProjectSettingsDialog
          bridge={bridge}
          board={board([chief(), ...["c1", "c2", "c3"].slice(0, count).map((name) => member(name, { role: "counsel", tier: null }))])}
          onChanged={nothing}
          onClose={nothing}
        />,
      );
    expect(texts(counsels(2), ".leader-empty")).toEqual(["Counsel (2/3)Hire Counsel"]);
    expect(texts(counsels(3), ".leader-empty button")).toEqual([]);
  });

  it("asks for a new project's folder, mandatory Chief + optional Counsels, and team slots (incl. Leads) below", () => {
    const page = drawn(<NewProjectDialog bridge={bridge} onStarted={nothing} onClose={nothing} />);
    expect(page.querySelector("dialog.dialog-wide")).not.toBeNull();
    expect(text(page.querySelector("h2"))).toBe("New project");
    const folder = page.querySelector("input[name='directory']");
    expect(folder?.hasAttribute("required")).toBe(true);
    expect(page.querySelector(".folder-pick button")).toBeNull();
    expect(texts(page, "legend")).toEqual(["Leadership", "Team slots", "Specs (Specmint)"]);
    // Mandatory Chief cannot be removed; Counsel empty well offers Hire Counsel (0/3).
    expect(page.querySelector(".leader-card[data-role='chief'] .slot-fire")).toBeNull();
    expect(texts(page, ".leader-empty button")).toEqual(["Hire Counsel"]);
    // Team slots open in the same three parts as Project settings: Leads, the tier table from Worker down, image designer.
    expect(page.querySelector("td[aria-label='the lead slot'], table.slots [data-role='lead'], table.slots [data-role='designer'], table.slots [colspan='4']")).toBeNull();
    expect([...page.querySelectorAll(".slot-grid > *")].map((one) => one.getAttribute("data-role") ?? one.className)).toEqual(["lead", "slots-scroll", "designer"]);
    expect(text(page.querySelector("[aria-label='the lead slot'] .slot-band-title"))).toBe("Leads 0/5");
    expect(texts(page, "div.slot-band[aria-label='the lead slot'] button")).toEqual(["Hire"]);
    expect(text(page.querySelector("[aria-label='the image designer slot'] .slot-band-title"))).toBe("image designer 0/1");
    expect(texts(page, "table.slots thead th")).toEqual(["Role", "critical", "complex", "standard", "light"]);
    expect(page.querySelector("table.slots tbody tr")?.getAttribute("data-role")).toBe("worker");
    expect([...page.querySelectorAll("button")].some((one) => one.textContent === "Add a worker" || one.textContent === "Suggest a team")).toBe(false);
    expect(text(page.querySelector("form"))).not.toContain("copy of the project");
    expect(texts(page, ".dialog-actions button")).toEqual(["Cancel", "Start project"]);
    const inApp = drawn(<NewProjectDialog bridge={bridge} chooseFolder={async () => null} onStarted={nothing} onClose={nothing} />);
    expect(text(inApp.querySelector(".folder-pick button"))).toBe("Choose…");
  });

  it("asks each worker for its role and its tier, the tier unchosen until the person chooses it", () => {
    const page = drawn(<RoleAndTier draft={{ name: "w1", harness: "pi", model: "", effort: "", read: null, args: [], role: "worker", tier: "" }} onChange={nothing} about="worker 1" />);
    expect(texts(page, "select[aria-label='Role of worker 1'] option")).toEqual([
      "worker: edits project files, integrates work, and runs checks",
      "frontend designer: designs and builds UI layout, styles, and motion",
      "architect / advisor: researches, weighs options, and recommends designs; read-only unless asked for design documents",
      "reviewer: reviews finished work and reports numbered findings",
      "tester: runs checks and writes requested tests",
      "image designer: generates images with Codex or Antigravity (no tier; max 1)",
    ]);
    const tier = page.querySelector<HTMLSelectElement>("select[aria-label='Tier of worker 1']");
    expect(tier?.hasAttribute("required")).toBe(true);
    expect(tier?.value).toBe("");
    expect(texts(page, "select[aria-label='Tier of worker 1'] option")).toEqual(["choose one", "critical", "complex", "standard", "light"]);
    // One chosen is shown chosen, with no empty choice left.
    const chosen = drawn(<RoleAndTier draft={{ name: "r1", harness: "pi", model: "", effort: "", read: null, args: [], role: "reviewer", tier: "complex" }} onChange={nothing} about="worker 2" />);
    expect(texts(chosen, "select[aria-label='Tier of worker 2'] option")).toEqual(["critical", "complex", "standard", "light"]);
    expect(chosen.querySelector("select[aria-label='Role of worker 2'] option[selected]")?.textContent).toBe("reviewer: reviews finished work and reports numbered findings");
    expect(chosen.querySelector("select[aria-label='Tier of worker 2'] option[selected]")?.textContent).toBe("complex");
  });

  it("marks a harness that is not found on this computer, and shows one the host does not list as it is", () => {
    const harnesses = [
      { id: "claude", displayName: "Claude Code", installed: true, canGenerateImages: false, supportsMcp: true },
      { id: "devin", displayName: "Devin", installed: false, canGenerateImages: false, supportsMcp: false },
    ];
    const page = drawn(<MemberFields draft={{ name: "w1", harness: "gone", model: "", effort: "", read: null, args: [], role: "worker", tier: "" }} harnesses={harnesses} models={{ reads: {}, refresh: nothing }} onChange={nothing} about="w1" />);
    expect(texts(page, "select[aria-label='Harness for w1'] option")).toEqual(["Claude Code", "Devin (not found on this computer)", "gone (not found on this computer)"]);
    // No field for the harness's own arguments.
    expect(page.querySelector("textarea")).toBeNull();
  });

  it("confirms removing a project without touching its folder on disk and offers Remove project in settings", () => {
    const page = drawn(
      <RemoveProjectDialog
        bridge={bridge}
        project={{ slug: "demo", name: "The demo", dir: "/work/demo", description: null, paused: true }}
        onRemoved={nothing}
        onClose={nothing}
      />,
    );
    expect(text(page.querySelector("h2"))).toBe("Remove project");
    expect(text(page.querySelector(".dialog-form"))).toContain("/work/demo");
    expect(text(page.querySelector(".dialog-form"))).toContain("will not be touched");
    expect(texts(page, ".dialog-actions button")).toEqual(["Cancel", "Remove project"]);

    const settings = drawn(
      <ProjectSettingsDialog bridge={bridge} board={board([chief()])} onChanged={nothing} onRemove={nothing} onClose={nothing} />,
    );
    expect(texts(settings, ".dialog-actions button")).toEqual(["Remove project…", "Close"]);
  });
});
