// @vitest-environment jsdom
// The team's slots in Project settings and New project: wide dialog, top Leadership cards,
// dashed empty Hire wells, raised holder cards with top-right Fire (disabled with refusal
// reason when busy or sole coordinator) + inline confirmation, locked Role/Tier on Hire,
// editable Tier on Edit, and zero Give-to or Suggest-a-team controls.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostResponse } from "../bindings/HostResponse";
import type { LimitView } from "../bindings/LimitView";
import type { MemberView } from "../bindings/MemberView";
import type { MoveView } from "../bindings/MoveView";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
import { NewProjectDialog, ProjectSettingsDialog } from "./ProjectDialogs";
import { expandInstanceNames, roleWords, takesTasks } from "./projectForms";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const calls: BoardCall[] = [];
/** A test's own answer to one call, in place of the fixed one below. */
let answers: Partial<Record<BoardCall["call"], (call: BoardCall) => HostResponse>> = {};
const bridge: Bridge = {
  onEvent: () => () => undefined,
  request: async (request): Promise<HostResponse> => {
    if (request.op !== "board") {
      return { kind: "ok" };
    }
    calls.push(request.call);
    const call = request.call;
    const own = answers[call.call]?.(call);
    if (own) {
      return own;
    }
    if (call.call === "harnesses") {
      return {
        kind: "board",
        reply: {
          reply: "harnesses",
          harnesses: [
            { id: "pi", displayName: "Pi", installed: true, canGenerateImages: false, supportsMcp: true },
            { id: "codex", displayName: "Codex", installed: true, canGenerateImages: true, supportsMcp: true },
          ],
        },
      };
    }
    if (call.call === "models") {
      return {
        kind: "board",
        reply: {
          reply: "models",
          harness: call.harness,
          listing: {
            models: [{ id: "luna", provider: "openai", label: "Luna", efforts: ["low", "high"], defaultEffort: "low", markedDefault: true }],
            readAt: 1,
            freshness: { state: "fresh" },
            how: "",
          },
          read: "r.1",
        },
      };
    }
    if (call.call === "memberAdd" || call.call === "memberBackup") {
      return {
        kind: "board",
        reply: {
          reply: "member",
          member: {
            name: call.call === "memberAdd" ? call.name : (call.name ?? `${call.of}-backup`),
            role: call.call === "memberAdd" ? call.role : "worker",
            harness: call.harness,
            model: call.model,
            effort: call.effort,
            modelName: call.model,
            args: call.args,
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
            backupOf: call.call === "memberBackup" ? call.of : null,
            terminals: [],
            tier: call.call === "memberAdd" ? call.tier : "standard",
          },
        },
      };
    }
    if (call.call === "memberChange") {
      return { kind: "board", reply: { reply: "memberChanged", member: { ...member(call.name), harness: call.harness, model: call.model, effort: call.effort } } };
    }
    if (call.call === "memberToBackup") {
      // The member the host replies with has its own role: a Lead's swap, or a worker's move.
      const swap = call.name.startsWith("lead");
      return {
        kind: "board",
        reply: {
          reply: "memberSwitched",
          member: member(call.name, swap ? { role: "lead", tier: null } : {}),
        },
      };
    }
    if (call.call === "memberRemove") {
      return {
        kind: "board",
        reply: {
          reply: "memberRemoved",
          name: call.name,
          backup: null,
          handed_over_tasks: 0,
          handed_over_messages: 0,
        },
      };
    }
    return { kind: "board", reply: { reply: "ok" } as never };
  },
};

const member = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "worker",
  harness: "pi",
  model: "openai/luna",
  effort: "low",
  modelName: "openai/luna",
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
  terminals: [],
  tier: "standard",
  ...over,
});
const task = (id: string, assignee: string | null, state: TaskView["state"]): TaskView => ({
  id,
  title: `Task ${id}`,
  brief: "do it",
  state,
  assignee,
  result: null,
  changedAtMs: 0,
  checked: null,
  routed: null,
});
const board = (members: MemberView[], tasks: TaskView[] = []): BoardView => ({
  project: { slug: "p", name: "P", dir: "/p", description: null, paused: false },
  members,
  tasks,
  unreadForYou: 0,
  change: 0,
});

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  calls.length = 0;
  answers = {};
  document.body.replaceChildren();
  vi.useRealTimers();
});

const drawn = async (node: React.ReactNode) => {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  await act(async () => root?.render(node));
  await act(async () => undefined);
  return page;
};
/** A slot by its accessible name: a cell of the tier table, or a tier-less role's own section. */
const cell = (page: HTMLElement, slot: string) => {
  const found = page.querySelector<HTMLElement>(`[aria-label='the ${slot} slot']`);
  if (!found) throw new Error(`no slot ${slot}`);
  return found;
};
/** Whether `first` comes before `second` in the page. */
const before = (first: Element, second: Element) => Boolean(first.compareDocumentPosition(second) & Node.DOCUMENT_POSITION_FOLLOWING);
const TIERED_ROWS = ["worker", "frontend", "architect", "reviewer", "tester"];
/**
 * The owner's structure for Team slots, the same in both dialogs: Leads above the tier table
 * and image designer below it, each outside the table with no cell, column or tier heading of
 * its own; the tier headings directly above Worker.
 */
const expectTierlessOutsideTheTable = (page: HTMLElement) => {
  const table = page.querySelector<HTMLTableElement>("table.slots")!;
  const leads = cell(page, "lead");
  const designer = cell(page, "image designer");
  expect([...page.querySelectorAll("table.slots thead th")].map(words)).toEqual(["Role", "critical", "complex", "standard", "light"]);
  expect([...table.querySelectorAll("tbody tr[data-role]")].map((tr) => tr.getAttribute("data-role"))).toEqual(TIERED_ROWS);
  // The tier headings are the row directly above Worker: nothing tier-less sits under them.
  expect(table.tHead?.nextElementSibling).toBe(table.tBodies[0]);
  expect(table.tBodies[0]?.firstElementChild?.getAttribute("data-role")).toBe("worker");
  for (const band of [leads, designer]) {
    expect(band.matches("div.slot-band[role='group']")).toBe(true);
    expect(band.closest("table, tr, td, th, .slots-scroll")).toBeNull();
    expect(band.querySelector("table, td, th, [colspan]")).toBeNull();
    expect(band.querySelectorAll("h3.slot-band-title")).toHaveLength(1);
    // No multi-instance bar and no second count: the heading is the one place it is said.
    expect(band.querySelector(".slot-count, .slot-add-more, .slot-cards-grid")).toBeNull();
  }
  expect(page.querySelectorAll(".slot-band")).toHaveLength(2);
  expect(table.querySelector("[data-role='lead'], [data-role='designer'], [colspan='4']")).toBeNull();
  expect(leads.parentElement).toBe(designer.parentElement);
  expect(leads.parentElement).toBe(table.closest(".slots-scroll")?.parentElement);
  expect(before(leads, table)).toBe(true);
  expect(before(table, designer)).toBe(true);
  return { table, leads, designer };
};
const heading = (band: Element) => words(band.querySelector(".slot-band-title"));
const hint = (band: Element) => words(band.querySelector(".slot-band-head .slot-role-hint"));
const button = (within: ParentNode, label: string) => {
  const found =
    within.querySelector<HTMLButtonElement>(`button[aria-label='${label}']`) ??
    [...within.querySelectorAll("button")].find((one) => one.textContent === label);
  if (!found) throw new Error(`no button ${label}`);
  return found;
};
const press = async (within: ParentNode, label: string) => {
  const found = button(within, label);
  await act(async () => found.click());
  await act(async () => undefined);
};
const field = (page: HTMLElement, label: string) => {
  const found = page.querySelector<HTMLInputElement | HTMLSelectElement>(`[aria-label='${label}']`);
  if (!found) throw new Error(`no field ${label}`);
  return found;
};
const set = (el: HTMLInputElement | HTMLSelectElement, value: string) => {
  const proto = el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  act(() => {
    Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(el, value);
    el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
};
const words = (el: Element | null) => (el?.textContent ?? "").replace(/\s+/g, " ").trim();

describe("Project settings: Leadership & team slots", () => {
  const team = [
    member("chief", { role: "chief", tier: null }),
    member("w1", { running: true }),
    member("w1-backup", { backupOf: "w1" }),
    member("w2", { stopped: true }),
    member("r2", { role: "reviewer", tier: "complex" }),
    member("d1", { role: "designer", tier: null, harness: "codex", model: null, effort: null }),
  ];

  it("shows Leadership at the top, Leads above the 4-tier table of taking roles, and image designer below it", async () => {
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team)} onChanged={() => undefined} onClose={() => undefined} />);
    expect(page.querySelector("dialog.dialog-wide")).not.toBeNull();
    const { leads, designer } = expectTierlessOutsideTheTable(page);
    // No Lead yet: the heading counts none of five, and the one free place offers the first.
    expect(heading(leads)).toBe("Leads 0/5");
    expect(hint(leads)).toBe("no tier · long-lived · one shared queue");
    expect(leads.querySelectorAll(".slot-card")).toHaveLength(0);
    expect([...leads.querySelectorAll("button")].map((one) => [one.getAttribute("aria-label"), words(one)])).toEqual([["Hire lead", "Hire"]]);
    // The one image designer fills its slot: counted, shown, and no further place offered.
    expect(heading(designer)).toBe("image designer 1/1");
    expect(hint(designer)).toBe("no tier");
    expect([...designer.querySelectorAll(".slot-card .member-name")].map(words)).toEqual(["@d1"]);
    expect(designer.querySelector(".slot-empty, button[aria-label^='Hire']")).toBeNull();
    expect([...page.querySelectorAll(".leader-card")].map((one) => one.getAttribute("data-member"))).toEqual(["chief"]);
    expect(page.querySelector(".slot-give")).toBeNull();
  });

  it("keeps two Leads in one section outside the tier table: one count, statuses, backups, and inline Hire, backup and Fire", async () => {
    const twoLeads = [
      member("chief", { role: "chief", tier: null }),
      member("lead1", { role: "lead", tier: null, running: true }),
      member("lead1-backup", { role: "lead", tier: null, backupOf: "lead1" }),
      member("lead2", { role: "lead", tier: null, stopped: true }),
      member("w1", {}),
      member("d1", { role: "designer", tier: null, harness: "codex", model: null, effort: null }),
    ];
    // The designer is mid-task: its Fire is refused where it stands, outside the table too.
    const page = await drawn(
      <ProjectSettingsDialog bridge={bridge} board={board(twoLeads, [task("T-9", "d1", "working")])} onChanged={() => undefined} onClose={() => undefined} />,
    );
    const { table, leads, designer } = expectTierlessOutsideTheTable(page);
    expect(heading(leads)).toBe("Leads 2/5");
    expect(leads.querySelector(".slot-band-count")?.getAttribute("title")).toBe("2 of 5 in this slot");
    // "2/5" is said once in the whole section, and "2×" not at all.
    expect(words(leads).match(/2\/5/g)).toHaveLength(1);
    expect(words(leads)).not.toContain("2×");
    const leadCards = [...leads.querySelectorAll(".slot-band-cards > .slot-card")];
    expect(leadCards.map((one) => one.getAttribute("data-member"))).toEqual(["lead1", "lead2"]);
    expect(leadCards.every((one) => one.getAttribute("data-role") === "lead")).toBe(true);
    // Status and backup of each, as on any card.
    expect(words(leadCards[0]!)).toContain("Pi · openai/luna · low");
    expect(words(leadCards[0]!)).toContain("running");
    expect(words(leadCards[0]!)).toContain("backup @lead1-backup");
    expect(words(leadCards[1]!)).toContain("stopped");
    const tools = (card: Element) => [...card.querySelectorAll(".slot-tools button")].map((one) => one.getAttribute("aria-label"));
    expect(tools(leadCards[0]!)).toEqual(["Edit lead1", "Switch lead1", "Switch lead1 to backup", "Change the backup of lead1", "Fire the backup of lead1"]);
    expect(tools(leadCards[1]!)).toEqual(["Edit lead2", "Switch lead2", "Add a backup for lead2"]);
    expect(button(leadCards[0]!, "Fire lead1").disabled).toBe(false);
    // The next free place comes after the cards, said without a second count.
    const free = leads.querySelector(".slot-band-cards > .slot-empty:last-child")!;
    expect([...leads.querySelectorAll("button[aria-label^='Hire']")].map((one) => [one.getAttribute("aria-label"), words(one)])).toEqual([
      ["Hire another lead", "+ Hire"],
    ]);
    expect(free.contains(button(leads, "Hire another lead"))).toBe(true);
    // The tier table is untouched: its multi-instance cells keep their own bar and count.
    expect(words(cell(page, "standard worker"))).toContain("@w1");
    expect(table.contains(cell(page, "standard worker"))).toBe(true);
    // The designer's refusal stands on its card in its own section.
    expect(heading(designer)).toBe("image designer 1/1");
    expect(words(designer)).toContain("busy on T-9");
    expect(button(designer, "Fire d1").disabled).toBe(true);
    expect(button(designer, "Fire d1").title).toBe("d1 still holds T-9: accept or cancel it before firing");

    // Hire opens inline inside the Leads section, capped at what is left of five, never in the table.
    await press(leads, "Hire another lead");
    const hireForm = leads.querySelector(":scope > .slot-open-row form.staff-add")!;
    expect(hireForm).not.toBeNull();
    expect(page.querySelectorAll(".slot-open-row")).toHaveLength(1);
    expect(table.querySelector(".slot-open-row")).toBeNull();
    expect(words(hireForm.querySelector(".slot-badge"))).toBe("Slot: lead");
    expect([...hireForm.querySelectorAll(".slot-count-btn")].map(words)).toEqual(["1×", "2×", "3×"]);
    expect(page.querySelector("select[aria-label='Tier of the new team member']")).toBeNull();
    set(field(page, "Harness for the new team member"), "pi");
    await press(hireForm, "Hire");
    expect(calls.filter((call) => call.call === "memberAdd")).toMatchObject([{ name: "lead3", role: "lead", tier: null, harness: "pi" }]);

    // A backup's form opens in the same place, for the Lead it was asked for.
    await press(leads, "Add a backup for lead2");
    const backupForm = leads.querySelector(":scope > .slot-open-row form")!;
    expect(backupForm).not.toBeNull();
    expect(table.querySelector(".slot-open-row")).toBeNull();
    set(field(page, "Harness for the backup of lead2"), "pi");
    await press(backupForm, "Hire");
    expect(calls.filter((call) => call.call === "memberBackup")).toMatchObject([{ of: "lead2", name: "lead2-backup", harness: "pi" }]);

    // Firing a Lead, or its backup, asks on its own card, as a worker's does: no handover opens.
    const asked = (card: Element) => words(card.querySelector(".slot-fire-confirm span"));
    await press(leads, "Fire lead2");
    expect(asked(leadCards[1]!)).toBe("Fire @lead2?");
    await press(leads, "Fire the backup of lead1");
    expect(asked(leadCards[0]!)).toBe("Fire @lead1-backup?");
    await press(leads, "Fire lead1");
    expect(asked(leadCards[0]!)).toBe("Fire @lead1? Its backup @lead1-backup leaves with it.");
    // One question at a time, and nothing of the old handover anywhere.
    expect(page.querySelectorAll(".slot-fire-confirm")).toHaveLength(1);
    expect(page.querySelector(".staff-add-lead-fire, [aria-label^='Hand over work from']")).toBeNull();
    expect(leads.querySelector("select")).toBeNull();
    expect(calls.filter((call) => call.call === "memberRemove")).toEqual([]);
  });

  it("offers no further Lead at five of five, and each tier-less section keeps its own empty place", async () => {
    const full = [member("chief", { role: "chief", tier: null }), ...["lead1", "lead2", "lead3", "lead4", "lead5"].map((name) => member(name, { role: "lead", tier: null }))];
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(full)} onChanged={() => undefined} onClose={() => undefined} />);
    const { leads, designer } = expectTierlessOutsideTheTable(page);
    expect(heading(leads)).toBe("Leads 5/5");
    expect(leads.querySelectorAll(".slot-band-cards > .slot-card")).toHaveLength(5);
    expect(words(leads)).toContain("ready on demand");
    expect(leads.querySelector(".slot-empty, button[aria-label^='Hire']")).toBeNull();
    // The image designer's place is empty: one well, with the first hire, and its form opens under it.
    expect(heading(designer)).toBe("image designer 0/1");
    expect([...designer.querySelectorAll("button")].map((one) => [one.getAttribute("aria-label"), words(one)])).toEqual([["Hire image designer", "Hire"]]);
    await press(designer, "Hire image designer");
    expect(words(designer.querySelector(":scope > .slot-open-row .slot-badge"))).toBe("Slot: image designer");
    expect(leads.querySelector(".slot-open-row")).toBeNull();
    expect(page.querySelector("table.slots .slot-open-row")).toBeNull();
  });

  it("shows a raised holder card with top-right Fire, status, backup, and disables Fire with refusal reason when busy", async () => {
    const busyTasks = [task("T-4", "w1", "working")];
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team, busyTasks)} onChanged={() => undefined} onClose={() => undefined} />);
    const worker = cell(page, "standard worker");
    expect([...worker.querySelectorAll(".slot-holder .member-name")].map(words)).toEqual(["@w1", "@w2"]);
    expect(words(worker.querySelector(".slot-count"))).toBe("2× 2/5");
    expect(worker.querySelector('button[aria-label="Hire another standard worker"]')).not.toBeNull();
    const w1 = worker.querySelector(".slot-holder");
    expect(words(w1)).toContain("Pi · openai/luna · low");
    expect(words(w1)).toContain("busy on T-4");
    expect(words(w1)).toContain("backup @w1-backup");
    // Fire on w1 is disabled with exact board refusal reason because it holds T-4.
    const fireW1 = button(w1!, "Fire w1");
    expect(fireW1.disabled).toBe(true);
    expect(fireW1.title).toBe("w1 still holds T-4: accept or cancel it before firing");
    // w2 holds no task so Fire is enabled, and its status is stopped.
    const w2 = worker.querySelectorAll(".slot-holder")[1]!;
    expect(words(w2)).toContain("stopped");
    expect(button(w2, "Fire w2").disabled).toBe(false);
    // Empty slot is a dashed well with a Hire button.
    expect(cell(page, "light tester").querySelector(".slot-empty")).not.toBeNull();
    expect(button(cell(page, "light tester"), "Hire light tester")).toBeTruthy();
  });

  it("opens inline slot-open-row with locked Role/Tier on Hire, inline confirmation on Fire, and editable Tier on Edit", async () => {
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team)} onChanged={() => undefined} onClose={() => undefined} />);
    await press(page, "Hire light tester");
    const form = page.querySelector("tr[data-role='tester'] + tr.slot-open-row form");
    expect(form).not.toBeNull();
    expect(words(form!.querySelector(".slot-badge"))).toBe("Slot: light tester");
    expect(page.querySelector("select[aria-label='Role of the new team member']")).toBeNull();
    expect(page.querySelector("select[aria-label='Tier of the new team member']")).toBeNull();
    set(field(page, "Harness for the new team member"), "pi");
    await press(form!, "Hire");
    expect(calls.filter((call) => call.call === "memberAdd")).toMatchObject([{ role: "tester", tier: "light", harness: "pi", model: "openai/luna" }]);

    // Fire uses inline confirmation on the card.
    const r2Card = cell(page, "complex reviewer").querySelector(".slot-holder")!;
    await press(r2Card, "Fire r2");
    expect(calls.filter((call) => call.call === "memberRemove")).toEqual([]);
    await press(r2Card, "Confirm fire r2");
    // Firing a backup asks first too.
    await press(page, "Fire the backup of w1");
    expect(calls.filter((call) => call.call === "memberRemove")).toEqual([{ call: "memberRemove", name: "r2" }]);
    expect(page.textContent).toContain("Fire @w1-backup?");
    await press(page, "Confirm fire the backup of w1");
    expect(calls.filter((call) => call.call === "memberRemove")).toEqual([
      { call: "memberRemove", name: "r2" },
      { call: "memberRemove", name: "w1-backup" },
    ]);

    await press(page, "Add a backup for r2");
    expect(page.querySelector("tr[data-role='reviewer'] + tr.slot-open-row form")).not.toBeNull();
    set(field(page, "Harness for the backup of r2"), "pi");
    await press(page.querySelector("tr.slot-open-row form")!, "Hire");
    expect(calls.filter((call) => call.call === "memberBackup")).toMatchObject([{ of: "r2", name: "r2-backup", harness: "pi", model: "openai/luna" }]);

    // Edit keeps Role locked as a badge and Tier editable.
    await press(page, "Edit w1");
    const editForm = page.querySelector("tr[data-role='worker'] + tr.slot-open-row form")!;
    expect(words(editForm.querySelector(".slot-badge"))).toBe("Role: worker");
    expect(field(page, "Tier of w1")).toBeTruthy();
    set(field(page, "Tier of w1"), "complex");
    await press(editForm, "Save");
    expect(calls.filter((call) => call.call === "memberChange")).toMatchObject([{ name: "w1" }]);
    expect(calls.filter((call) => call.call === "memberTier")).toEqual([{ call: "memberTier", name: "w1", tier: "complex" }]);
  });

  it("hires tier-less Leads inside Team slots and supports Switch to backup", async () => {
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team)} onChanged={() => undefined} onClose={() => undefined} />);
    await press(page, "Hire lead");
    set(field(page, "Harness for the new team member"), "pi");
    await press(page.querySelector("form.staff-add")!, "Hire");
    expect(calls.filter((call) => call.call === "memberAdd")).toMatchObject([{ role: "lead", tier: null }]);

    // Running Lead with a backup exposes Switch to backup with After turn / Now confirmation.
    const withLeadBackup = [
      member("chief", { role: "chief", tier: null }),
      member("lead1", { role: "lead", tier: null, running: true }),
      member("lead1-backup", { role: "lead", tier: null, backupOf: "lead1" }),
    ];
    const page2 = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(withLeadBackup)} onChanged={() => undefined} onClose={() => undefined} />);
    const leadCard = cell(page2, "lead").querySelector(".slot-holder")!;
    await press(leadCard, "Switch to backup");
    await press(leadCard, "Now");
    expect(calls.filter((call) => call.call === "memberToBackup")).toEqual([{ call: "memberToBackup", name: "lead1", now: true }]);
  });

  // `QM-08`, `QM-09`, `QM-13`: Settings words every limit with the one formatter, offers Try
  // again from the host's facts, and tells each outcome as the host replied. Times are local
  // clock times, built from local parts: Wednesday 13 January 2027, 15:00.
  const clockAt = (hour: number, minute: number) => new Date(2027, 0, 13, hour, minute).getTime();
  const NOW = clockAt(15, 0);
  const atNow = () => vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"], now: NOW });
  const heldLimit = (over: Partial<LimitView> = {}): LimitView => ({
    kind: "usage", heading: "Usage limit reached", atMs: clockAt(14, 2), task: "T-9",
    coverage: { state: "held", why: { reason: "noBackup" } }, next: { kind: "afterHeld", task: "T-9" }, ...over,
  });
  const seatLimit = (coverage: LimitView["coverage"]): LimitView => {
    const seat = heldLimit({ next: { kind: "notRunning" } });
    delete seat.task;
    return coverage ? { ...seat, coverage } : seat;
  };
  const pause = (heading = "Model unavailable", untilMs = NOW + 30 * 60_000): LimitView => ({
    kind: heading === "Model unavailable" ? "model" : "errors", heading, pauseUntilMs: untilMs, next: { kind: "notRunning" },
  });
  const settings = (members: MemberView[], tasks: TaskView[] = [], paused = false) => (
    <ProjectSettingsDialog
      bridge={bridge} board={{ ...board(members, tasks), project: { ...board([]).project, paused } }}
      onChanged={() => undefined} onClose={() => undefined}
    />
  );
  const chief = () => member("chief", { role: "chief", tier: null });
  /** A member's own card: a slot's holder, or a Leadership card. */
  const slot = (page: HTMLElement, name: string) => page.querySelector<HTMLElement>(`:is(.slot-card, .leader-card)[data-member="${name}"]`)!;
  const limits = (within: Element) => [...within.querySelectorAll(".member-cooldown")].map((one) => [one.getAttribute("data-tone"), words(one)]);
  const told = (page: HTMLElement) => ({
    done: [...page.querySelectorAll('.dialog-note[role="status"]')].map((one) => [one.getAttribute("data-tone"), words(one)]),
    failed: [...page.querySelectorAll('.dialog-refusal[role="alert"]')].map(words),
  });
  const started = (shown: MemberView, failed: string | null = null): HostResponse => ({ kind: "board", reply: { reply: "memberStarted", member: shown, failed } });

  it("shows the board's pause on a slot card as a clock time, and says what Try again ended", async () => {
    atNow();
    // An older host: one stored sentence and an end. It becomes a heading and the pause, nothing else.
    const older = member("w1", { cooldownReason: "its model is unavailable or has been moved", cooldownUntilMs: NOW + 30 * 60_000 });
    const own = member("w2", { tier: "complex", limit: pause() });
    answers.memberStart = () => started(member("w2", { tier: "complex" }));
    const page = await drawn(settings([chief(), older, own]));
    const card = cell(page, "standard worker").querySelector(".slot-card")!;
    expect(limits(card)).toEqual([["neutral", "Model unavailable · Board pause ends 15:30"]]);
    expect(card.querySelector(".member-cooldown time")?.getAttribute("datetime")).toBe(new Date(NOW + 30 * 60_000).toISOString());
    expect(words(card)).not.toMatch(/Reported|its model is unavailable|cooldown|in ~/i);
    // An older host's pause offers no retry (QM-A26). The pause a host of today sends as a fact does.
    expect(card.querySelector('button[aria-label^="Try "]')).toBeNull();
    await press(page, "Try @w2 again now: ends its board pause");
    expect(calls.filter((call) => call.call === "memberStart")).toEqual([{ call: "memberStart", name: "w2" }]);
    expect(told(page)).toEqual({ done: [["ok", "Board pause ended for @w2."]], failed: [] });
  });

  it("words every limit from the host's facts on its own card, and offers Try again only where they do: Chief, Counsel, Lead and backups", async () => {
    atNow();
    const team = [
      member("chief", { role: "chief", tier: null, harness: "codex", limit: seatLimit(undefined) }),
      member("counsel", { role: "counsel", tier: null, harness: "muse", limit: pause("Paused after errors") }),
      member("lead1", { role: "lead", tier: null, harness: "devin", limit: seatLimit({ state: "swapped", runsOn: "lead1-b" }) }),
      member("lead1-b", { role: "lead", tier: null, backupOf: "lead1" }),
      member("w1", {
        running: true,
        limit: heldLimit({ heading: "Fable limit reached", task: "T-21", providerResetMs: clockAt(16, 25), coverage: { state: "moved", to: "w1-backup" }, next: { kind: "afterTask", task: "T-21", on: "w1-backup" } }),
      }),
      member("w1-backup", { backupOf: "w1", harness: "agy", limit: pause() }),
      member("fe2", { role: "frontend", harness: "claude", limit: heldLimit() }),
      member("w4", { tier: "complex", running: true, limit: { kind: "rate", heading: "Rate limited by provider", task: "T-12", next: { kind: "afterTask", task: "T-12", on: "w4" } } }),
      member("w5", { tier: "light" }),
    ];
    const tasks = [task("T-9", "fe2", "working"), task("T-21", "w1-backup", "working"), task("T-12", "w4", "working")];
    const page = await drawn(settings(team, tasks));
    // The list is a row for each member with a limit of its own, in the board's order.
    expect([...page.querySelectorAll(".board-cooldowns > li")].map((one) => one.getAttribute("data-limit-member")))
      .toEqual(["chief", "counsel", "lead1", "w1", "w1-backup", "fe2", "w4"]);
    expect(page.querySelector(".board-cooldowns")?.getAttribute("aria-label")).toBe("Limits and holds");
    // Settings repeats what the Board announces: it tells a screen reader of no hold itself.
    expect(page.querySelector('.board-cooldowns [role="status"], .member-cooldown [role="status"]')).toBeNull();
    expect(limits(slot(page, "chief"))).toEqual([["hold", "Usage limit reached · refused 14:02 · provider gave no reset time Its work on hold · no backup"]]);
    expect(limits(slot(page, "counsel"))).toEqual([["neutral", "Paused after errors · Board pause ends 15:30"]]);
    expect(limits(slot(page, "lead1"))).toEqual([[
      "neutral", "Usage limit reached · refused 14:02 · provider gave no reset time Seat now runs its backup's model; the refused runs are on @lead1-b",
    ]]);
    // A primary's own limit, then its backup's own under the backup's name: a backup is not marked for taking a task over.
    expect(limits(slot(page, "w1"))).toEqual([
      ["neutral", "Fable limit reached · refused 14:02 on T-21 · provider resets 16:25 T-21 now with @w1-backup (backup) Takes new tasks once @w1-backup finishes T-21"],
      ["neutral", "Model unavailable · Board pause ends 15:30"],
    ]);
    expect([...slot(page, "w1").querySelectorAll(".member-meta, .member-cooldown")].map(words).slice(-2)).toEqual([
      "backup @w1-backup", "Model unavailable · Board pause ends 15:30",
    ]);
    expect(limits(slot(page, "fe2"))).toEqual([[
      "hold", "Usage limit reached · refused 14:02 on T-9 · provider gave no reset time T-9 on hold · no backup New tasks wait until T-9 is reassigned, resumed or cancelled",
    ]]);
    expect(words(slot(page, "fe2"))).toContain("has T-9");
    expect(limits(slot(page, "w4"))).toEqual([["neutral", "Rate limited by provider on T-12 Takes new tasks once @w4 finishes T-12"]]);
    expect(limits(slot(page, "w5"))).toEqual([]);
    // Try again where the facts offer it: a refused seat by its name alone, a held task and a live
    // rate error by their task, a paused backup by its own name. None where the backup has the
    // task, and none for a Lead whose swap is done.
    expect([...page.querySelectorAll('button[aria-label^="Try "]')].map((el) => [el.closest("[data-member]")?.getAttribute("data-member"), words(el), el.getAttribute("aria-label")])).toEqual([
      ["chief", "Try @chief again now", "Try @chief again now"],
      ["counsel", "Try @counsel again now", "Try @counsel again now: ends its board pause"],
      ["w4", "Try @w4 again now", "Try @w4 again now: resumes T-12"],
      ["w1", "Try @w1-backup again now", "Try @w1-backup again now: ends its board pause"],
      ["fe2", "Try @fe2 again now", "Try @fe2 again now: resumes T-9"],
    ]);
    expect(words(page)).not.toMatch(/Reported|cooldown|cooling|scope unknown|routing pause|in ~\d/i);
    await press(page, "Try @w1-backup again now: ends its board pause");
    await press(page, "Try @chief again now");
    expect(calls.filter((call) => call.call === "memberStart")).toEqual([{ call: "memberStart", name: "w1-backup" }, { call: "memberStart", name: "chief" }]);
  });

  it("keeps the refusal on its member's card once its held task was given on, with no Try again, and marks neither the taker nor the backup (QM-A32)", async () => {
    atNow();
    // What the host sends after `task assign T-9 w4`: @w3's fact is `moved` with who moved it, and its slot is free again.
    const team = (by: string) => [
      chief(),
      member("w3", { limit: heldLimit({ coverage: { state: "moved", to: "w4", by }, next: { kind: "triesFirst" } }) }),
      member("w3-b", { backupOf: "w3" }),
      member("w4", { tier: "complex", harness: "pi", running: true }),
    ];
    const tasks = [task("T-9", "w4", "working")];
    const FACT = "Usage limit reached · refused 14:02 on T-9 · provider gave no reset time";
    const page = await drawn(settings(team("chief"), tasks));
    // Neutral, on the refused member alone: its own card, and the one row of the list.
    expect(limits(slot(page, "w3"))).toEqual([["neutral", `${FACT} T-9 moved to @w4 by @chief Its next new task tries @w3 first.`]]);
    expect([...page.querySelectorAll(".board-cooldowns > li")].map((one) => [one.getAttribute("data-limit-member"), one.querySelector("[data-limit]")?.getAttribute("data-tone")])).toEqual([["w3", "neutral"]]);
    // The member that has the task now is not marked for taking it, and the backup that never took it is not named as having it.
    expect(limits(slot(page, "w4"))).toEqual([]);
    expect(words(slot(page, "w4"))).toContain("busy on T-9");
    expect(words(slot(page, "w3"))).not.toMatch(/(has|busy on) T-9/);
    // Nothing is held, so nothing is offered to try, and no task of @w3's is under way to move.
    expect(page.querySelector('button[aria-label^="Try "]')).toBeNull();
    expect(slot(page, "w3").querySelector('[aria-label^="Move "]')).toBeNull();
    // Given by the person: the same fact, with that said.
    await act(async () => root?.render(settings(team("you"), tasks)));
    expect(limits(slot(page, "w3"))).toEqual([["neutral", `${FACT} T-9 moved to @w4 by you Its next new task tries @w3 first.`]]);
    expect(page.querySelector('button[aria-label^="Try "]')).toBeNull();
    expect(words(page)).not.toMatch(/Reported|cooldown|cooling|scope unknown|routing pause|in ~\d|on hold/i);
    expect(calls.some((call) => call.call === "memberStart" || call.call === "memberToBackup")).toBe(false);
  });

  it("withholds Try again after the person's Stop, in a paused project, and while a stop is unconfirmed", async () => {
    atNow();
    const guarded = member("w3", { limit: heldLimit(), boardLinks: [{ task: "T-9", state: "endUnconfirmed", sinceMs: NOW, action: "personInspect" }] });
    const page = await drawn(settings([member("w1", { stopped: true, limit: heldLimit() }), guarded, member("chief", { role: "chief", tier: null, stopped: true, limit: seatLimit(undefined) })]));
    // Each still says what is recorded of it.
    expect(page.querySelectorAll(".member-cooldown")).toHaveLength(3);
    expect(page.querySelector('button[aria-label^="Try "]')).toBeNull();
    act(() => root?.unmount());
    document.body.replaceChildren();
    const inPaused = await drawn(settings([member("w1", { limit: heldLimit() }), member("w2", { tier: "complex", limit: pause() })], [], true));
    expect(inPaused.querySelectorAll(".member-cooldown")).toHaveLength(2);
    expect(inPaused.querySelector('button[aria-label^="Try "]')).toBeNull();
  });

  it("offers no Try again in Settings while the project is paused, from the project's own state, and offers it again on Resume (QM-A28)", async () => {
    atNow();
    // What a host sends for a paused project: the same facts, with `notRunning`. No member says it is paused.
    const notRunning = { next: { kind: "notRunning" } } as const;
    const team = [
      member("chief", { role: "chief", tier: null, limit: seatLimit(undefined) }),
      member("counsel", { role: "counsel", tier: null, limit: seatLimit(undefined) }),
      member("lead1", { role: "lead", tier: null, limit: seatLimit({ state: "swapped", runsOn: "lead1-b" }) }),
      member("lead1-b", { role: "lead", tier: null, backupOf: "lead1" }),
      member("w3", { limit: heldLimit(notRunning) }),
      member("w1", { tier: "complex" }), member("w1-backup", { tier: "complex", backupOf: "w1", limit: pause() }),
      // The person's Stop, and a stop the board could not confirm: each keeps its own guard after Resume.
      member("w8", { tier: "light", stopped: true, limit: heldLimit({ task: "T-30", ...notRunning }) }),
      member("w9", { tier: "critical", limit: heldLimit({ task: "T-31", ...notRunning }), boardLinks: [{ task: "T-31", state: "endUnconfirmed", sinceMs: NOW, action: "personStopThenStart" }] }),
    ];
    const tasks = [task("T-9", "w3", "working")];
    const page = await drawn(settings(team, tasks, true));
    const facts = () => [...page.querySelectorAll(".member-cooldown")].map((one) => [one.closest("[data-member]")?.getAttribute("data-member"), one.getAttribute("data-tone"), words(one)]);
    const list = () => words(page.querySelector(".board-cooldowns"));
    const retries = () => [...page.querySelectorAll('button[aria-label^="Try "]')].map((one) => one.getAttribute("aria-label")).sort();

    // Paused: every recorded fact is on show, on its own card and in the list, and nothing offers a retry.
    const whilePaused = facts();
    const listPaused = list();
    expect(whilePaused.map(([name, tone]) => [name, tone])).toEqual([
      ["chief", "hold"], ["counsel", "hold"], ["lead1", "neutral"], ["w9", "hold"], ["w1", "neutral"], ["w3", "hold"], ["w8", "hold"],
    ]);
    expect(retries()).toEqual([]);
    expect(words(page)).not.toMatch(/Try (@\S+ |backup )?again/);

    // Resumed: the same facts, word for word, and Try again where the facts offer it. The stopped
    // member and the one whose stop is unconfirmed still offer none.
    await act(async () => root?.render(settings(team, tasks, false)));
    expect(facts()).toEqual(whilePaused);
    expect(list()).toBe(listPaused);
    expect(retries()).toEqual([
      "Try @chief again now", "Try @counsel again now", "Try @w1-backup again now: ends its board pause", "Try @w3 again now: resumes T-9",
    ]);

    // Paused again: the controls go, and not a word of the facts changes.
    await act(async () => root?.render(settings(team, tasks, true)));
    expect(facts()).toEqual(whilePaused);
    expect(list()).toBe(listPaused);
    expect(retries()).toEqual([]);
    expect(calls.some((call) => call.call === "memberStart")).toBe(false);
  });

  it("shows a Lead's swapped seat as a fact with no Try again, running or not, and keeps the retry of a later hold already swapped", async () => {
    atNow();
    const team = (lead: Partial<MemberView>) => [
      chief(), member("lead1", { role: "lead", tier: null, ...lead }), member("lead1-b", { role: "lead", tier: null, backupOf: "lead1" }),
    ];
    const swapped = seatLimit({ state: "swapped", runsOn: "lead1-b" });
    const fact = "Usage limit reached · refused 14:02 · provider gave no reset time Seat now runs its backup's model; the refused runs are on @lead1-b";
    const retries = (page: HTMLElement) => [...page.querySelectorAll('button[aria-label^="Try "]')].map((one) => one.getAttribute("aria-label"));
    // The swap is done and its terminal runs: the fact is shown, in the list and on its card, and nothing is offered to try.
    const page = await drawn(settings(team({ running: true, paneId: "pl", terminals: [{ paneId: "pl", task: null, held: null, status: null, running: true }], limit: swapped })));
    expect(limits(slot(page, "lead1"))).toEqual([["neutral", fact]]);
    expect([...page.querySelectorAll(".board-cooldowns > li")].map((one) => one.getAttribute("data-limit-member"))).toEqual(["lead1"]);
    expect(retries(page)).toEqual([]);
    expect(words(slot(page, "lead1"))).not.toMatch(/Try (@\S+ )?again/);
    // Its other controls are as they were.
    expect(button(slot(page, "lead1"), "Switch lead1 to backup")).toBeTruthy();
    // The same with its terminal ended.
    await act(async () => root?.render(settings(team({ off: "ended", limit: swapped }))));
    expect(limits(slot(page, "lead1"))).toEqual([["neutral", fact]]);
    expect(retries(page)).toEqual([]);
    // A later refusal of the swapped seat is a hold of its own: that one is tried again.
    await act(async () => root?.render(settings(team({ limit: seatLimit({ state: "held", why: { reason: "alreadySwapped" } }) }))));
    expect(limits(slot(page, "lead1"))).toEqual([["hold", "Usage limit reached · refused 14:02 · provider gave no reset time Its work on hold · already swapped"]]);
    expect(retries(page)).toEqual(["Try @lead1 again now"]);
    expect(calls.some((call) => call.call === "memberStart")).toBe(false);
  });

  describe("names and words that agree", () => {
    it("shows on each Try again in Settings the words its name begins with, a backup's by the backup's own name", async () => {
      atNow();
      const team = [
        member("chief", { role: "chief", tier: null, harness: "codex", limit: seatLimit(undefined) }),
        member("counsel", { role: "counsel", tier: null, harness: "muse", limit: pause("Paused after errors") }),
        member("lead1", { role: "lead", tier: null, limit: seatLimit({ state: "held", why: { reason: "alreadySwapped" } }) }),
        member("lead1-b", { role: "lead", tier: null, backupOf: "lead1" }),
        // A primary whose backup has its task: only the backup's own pause is tried.
        member("w1", {
          running: true,
          limit: heldLimit({ heading: "Fable limit reached", task: "T-21", coverage: { state: "moved", to: "w1-backup" }, next: { kind: "afterTask", task: "T-21", on: "w1-backup" } }),
        }),
        member("w1-backup", { backupOf: "w1", harness: "agy", limit: pause() }),
        // A primary and its backup, each refused in its own right: two buttons on one card.
        member("w2", { tier: "complex", limit: heldLimit({ task: "T-30", coverage: { state: "held", why: { reason: "backupBusy", task: "T-31" } }, next: { kind: "afterHeld", task: "T-30" } }) }),
        member("w2-b", { tier: "complex", backupOf: "w2", limit: heldLimit({ task: "T-31", coverage: { state: "held", why: { reason: "alreadyMoved" } }, next: { kind: "afterHeld", task: "T-31" } }) }),
        member("fe2", { role: "frontend", harness: "claude", limit: heldLimit() }),
        member("w4", { tier: "light", running: true, limit: { kind: "rate", heading: "Rate limited by provider", task: "T-12", next: { kind: "afterTask", task: "T-12", on: "w4" } } }),
      ];
      const tasks = [task("T-9", "fe2", "working"), task("T-21", "w1-backup", "working"), task("T-30", "w2", "working"), task("T-31", "w2-b", "working"), task("T-12", "w4", "working")];
      const page = await drawn(settings(team, tasks));
      const buttons = [...page.querySelectorAll<HTMLButtonElement>('button[aria-label^="Try "]')];
      // By its name: the card it is on, and the words it shows.
      expect(Object.fromEntries(buttons.map((one) => [one.getAttribute("aria-label"), [one.closest("[data-member]")?.getAttribute("data-member"), words(one)]]))).toEqual({
        "Try @chief again now": ["chief", "Try @chief again now"],
        "Try @counsel again now: ends its board pause": ["counsel", "Try @counsel again now"],
        "Try @lead1 again now": ["lead1", "Try @lead1 again now"],
        "Try @w1-backup again now: ends its board pause": ["w1", "Try @w1-backup again now"],
        "Try @w2 again now: resumes T-30": ["w2", "Try @w2 again now"],
        "Try @w2-b again now: resumes T-31": ["w2", "Try @w2-b again now"],
        "Try @fe2 again now: resumes T-9": ["fe2", "Try @fe2 again now"],
        "Try @w4 again now: resumes T-12": ["w4", "Try @w4 again now"],
      });
      // No two are named alike, and none shows only "Try again": a card's two say which member each starts.
      expect(buttons).toHaveLength(8);
      for (const one of buttons) {
        const name = one.getAttribute("aria-label") ?? "";
        // The words shown begin the name, in one piece and in order: saying them names this button, and this one alone.
        expect(name.startsWith(words(one)), name).toBe(true);
        expect(buttons.filter((other) => (other.getAttribute("aria-label") ?? "").includes(words(one))), name).toEqual([one]);
        // The name is the one thing said of it. What it adds is in a tip on the words, for a pointer.
        expect([one.getAttribute("title"), one.getAttribute("aria-describedby"), one.getAttribute("aria-description")], name).toEqual([null, null, null]);
        expect(one.querySelector("[title]")?.getAttribute("title") ?? null, name).toBe(name === words(one) ? null : name);
      }
      // Each starts the member it names: the backup's its backup, the primary's its primary.
      const onCard = (name: string) => [...slot(page, "w2").querySelectorAll<HTMLButtonElement>("button")].find((one) => words(one) === name)!;
      await act(async () => onCard("Try @w2-b again now").click());
      await act(async () => onCard("Try @w2 again now").click());
      await press(page, "Try @w1-backup again now: ends its board pause");
      expect(calls.filter((call) => call.call === "memberStart")).toEqual([
        { call: "memberStart", name: "w2-b" }, { call: "memberStart", name: "w2" }, { call: "memberStart", name: "w1-backup" },
      ]);
    });
  });

  const pane = (paneId: string, taskId: string | null, running = true) => ({ paneId, task: taskId, held: null, status: null, running });
  const without = ({ limit: _gone, ...rest }: MemberView): MemberView => rest;

  it("tells what Try again cleared apart from what it restarted, and a failed start by the host's own task and reason (QM-A20)", async () => {
    atNow();
    // Its held task's terminal has ended: pane p9 keeps its last screen.
    const w3 = member("w3", { limit: heldLimit(), paneId: "p9", terminals: [pane("p9", "T-9", false)] });
    const page = await drawn(settings([chief(), w3], [task("T-9", "w3", "working")]));
    const again = () => press(page, "Try @w3 again now: resumes T-9");
    const STILL = "Still showing for @w3: Usage limit reached · refused 14:02 on T-9 · provider gave no reset time / T-9 on hold · no backup.";
    const NOT_RUNNING = "The board's reply shows no terminal running for T-9 on @w3.";

    // An unconfirmed stop: nothing was cleared, nothing restarted, and the reason is the host's.
    answers.memberStart = () => started(w3, "T-9: its terminal did not confirm its stop");
    await again();
    expect(told(page)).toEqual({ done: [["pending", STILL]], failed: ["@w3 failed to start: T-9: its terminal did not confirm its stop"] });
    // A confirmed stop, then a launch that failed: the launch's own reason. With `failed` set the
    // task stays held, so the hold is neither dropped nor said as cleared.
    answers.memberStart = () => started(w3, "T-9: no such folder");
    await again();
    expect(told(page)).toEqual({ done: [["pending", STILL]], failed: ["@w3 failed to start: T-9: no such folder"] });
    // Cleared, with nothing shown running yet: said as cleared, and no restart is claimed.
    answers.memberStart = () => started(without(w3));
    await again();
    expect(told(page)).toEqual({ done: [["ok", "Hold cleared: T-9."], ["pending", NOT_RUNNING]], failed: [] });
    // Cleared and its task running in a new pane: each said on its own line.
    answers.memberStart = () => started(member("w3", { running: true, paneId: "p10", terminals: [pane("p10", "T-9")] }));
    await again();
    expect(told(page)).toEqual({ done: [["ok", "Hold cleared: T-9."], ["ok", "T-9 restarted on @w3."]], failed: [] });
    // Still recorded and not running: no success of any kind.
    answers.memberStart = () => started(w3);
    await again();
    expect(told(page)).toEqual({ done: [["pending", NOT_RUNNING], ["pending", STILL]], failed: [] });
    // A refusal changes nothing, and is said where it was pressed in the host's words.
    answers.memberStart = () => ({ kind: "error", code: "refused", message: "w3: its terminal did not confirm its stop" });
    await again();
    expect(told(page)).toEqual({ done: [], failed: ["w3: its terminal did not confirm its stop"] });
    expect(calls.filter((call) => call.call === "memberStart")).toHaveLength(6);
  });

  it("claims no restart for a terminal that was already running: a live rate error, a standing member, a cleared pause (QM-A20)", async () => {
    atNow();
    const rate: LimitView = { kind: "rate", heading: "Rate limited by provider", task: "T-12", next: { kind: "afterTask", task: "T-12", on: "w4" } };
    const w4 = member("w4", { running: true, paneId: "p12", terminals: [pane("p12", "T-12")], limit: rate });
    const refused = member("chief", { role: "chief", tier: null, running: true, paneId: "pc", terminals: [pane("pc", null)], limit: seatLimit(undefined) });
    const w5 = member("w5", { tier: "complex", running: true, paneId: "p3", terminals: [pane("p3", "T-3")], limit: pause() });
    const page = await drawn(settings([refused, w4, w5], [task("T-12", "w4", "working"), task("T-3", "w5", "working")]));
    const rateAgain = () => press(page, "Try @w4 again now: resumes T-12");
    const STILL_RATE = "Still showing for @w4: Rate limited by provider on T-12.";
    const SAME = "T-12 was already running on @w4: the board's reply shows no new start.";

    // The same pane and the same fact come back: nothing was cleared, and nothing restarted.
    answers.memberStart = () => started(w4);
    await rateAgain();
    expect(told(page)).toEqual({ done: [["pending", SAME], ["pending", STILL_RATE]], failed: [] });
    // The fact is gone and the pane is the same one: cleared, and still no restart.
    answers.memberStart = () => started(without(w4));
    await rateAgain();
    expect(told(page)).toEqual({ done: [["ok", "Cleared for @w4: Rate limited by provider."], ["pending", SAME]], failed: [] });
    // A new pane for that task is its restart, said apart from the fact the host still records.
    answers.memberStart = () => started({ ...w4, paneId: "p13", terminals: [pane("p13", "T-12")] });
    await rateAgain();
    expect(told(page)).toEqual({ done: [["ok", "T-12 restarted on @w4."], ["pending", STILL_RATE]], failed: [] });
    // Another task's new pane is not this task's restart.
    answers.memberStart = () => started({ ...w4, terminals: [pane("p12", "T-12"), pane("p14", "T-13")] });
    await rateAgain();
    expect(told(page)).toEqual({ done: [["pending", SAME], ["pending", STILL_RATE]], failed: [] });
    // Rejected: the host's words, and nothing else.
    answers.memberStart = () => ({ kind: "error", code: "refused", message: "w4: the terminal is busy" });
    await rateAgain();
    expect(told(page)).toEqual({ done: [], failed: ["w4: the terminal is busy"] });

    // A standing member's own terminal: the same pane with the same fact, then with its hold cleared, then a new pane.
    const SAME_SEAT = "@chief was already running: the board's reply shows no new start.";
    answers.memberStart = () => started(refused);
    await press(page, "Try @chief again now");
    expect(told(page)).toEqual({
      done: [["pending", SAME_SEAT], ["pending", "Still showing for @chief: Usage limit reached · refused 14:02 · provider gave no reset time / Its work on hold · no backup."]],
      failed: [],
    });
    answers.memberStart = () => started(without(refused));
    await press(page, "Try @chief again now");
    expect(told(page)).toEqual({ done: [["ok", "Hold cleared: @chief."], ["pending", SAME_SEAT]], failed: [] });
    answers.memberStart = () => started({ ...without(refused), paneId: "pd", terminals: [pane("pd", null)] });
    await press(page, "Try @chief again now");
    expect(told(page)).toEqual({ done: [["ok", "Hold cleared: @chief."], ["ok", "@chief restarted."]], failed: [] });

    // A pause that ended is only that: its task's terminal ran throughout.
    answers.memberStart = () => started(without(w5));
    await press(page, "Try @w5 again now: ends its board pause");
    expect(told(page)).toEqual({ done: [["ok", "Board pause ended for @w5."]], failed: [] });
    expect(words(page)).not.toMatch(/T-3 restarted|@w5 restarted/);
  });

  it("names a refused seat's retry by its seat, with no task, in Leadership (QM-A20)", async () => {
    atNow();
    const refused = member("chief", { role: "chief", tier: null, limit: seatLimit(undefined) });
    const page = await drawn(settings([refused, member("w1")]));
    answers.memberStart = () => started(refused, "its terminal did not confirm its stop");
    await press(page, "Try @chief again now");
    expect(told(page)).toEqual({
      done: [["pending", "Still showing for @chief: Usage limit reached · refused 14:02 · provider gave no reset time / Its work on hold · no backup."]],
      failed: ["@chief failed to start: its terminal did not confirm its stop"],
    });
    // It had no terminal, and the reply shows one running: that is its start.
    answers.memberStart = () => started(member("chief", { role: "chief", tier: null, running: true, paneId: "pc", terminals: [pane("pc", null)] }));
    await press(page, "Try @chief again now");
    expect(told(page)).toEqual({ done: [["ok", "Hold cleared: @chief."], ["ok", "@chief restarted."]], failed: [] });
    expect(words(page)).not.toMatch(/T-\d/);
  });

  it("tells a Lead's switch to backup from the host's reply, never from what was asked", async () => {
    const lead = (over: Partial<MemberView> = {}) => member("lead1", { role: "lead", tier: null, running: true, harness: "pi", model: "luna", ...over });
    const onBackups = { harness: "codex", model: "gpt-5.6", modelName: "GPT-5.6", effort: "high" } as const;
    const team = [chief(), lead(), member("lead1-backup", { role: "lead", tier: null, backupOf: "lead1", ...onBackups })];
    const switched = (shown: MemberView): HostResponse => ({ kind: "board", reply: { reply: "memberSwitched", member: shown } });
    const page = await drawn(settings(team));
    const card = slot(page, "lead1");
    const asked = () => calls.filter((call) => call.call === "memberToBackup");
    const ask = async (when: "After turn" | "Now") => {
      await press(card, "Switch lead1 to backup");
      await press(card, when);
    };

    // Asked for after its turn, and the host did it at once (it had no turn to wait for): said as
    // done, with what the reply shows the Lead on. Nothing is promised from the request.
    answers.memberToBackup = () => switched(lead(onBackups));
    await ask("After turn");
    expect(asked()).toEqual([{ call: "memberToBackup", name: "lead1", now: false }]);
    expect(told(page)).toEqual({ done: [["ok", "@lead1 is now on its backup's Codex · GPT-5.6 · high."]], failed: [] });
    // Asked for now, and the host put it off to the turn's end: said as waiting, with the reply's own target.
    answers.memberToBackup = () => switched(lead({ switchingTo: "codex (gpt-5.6 · high)" }));
    await ask("Now");
    expect(asked()[1]).toEqual({ call: "memberToBackup", name: "lead1", now: true });
    expect(told(page)).toEqual({ done: [["pending", "@lead1 changes to its backup's codex (gpt-5.6 · high) after its current turn."]], failed: [] });
    // Done, with its terminal still as it was started: said as set, and no launch is promised.
    answers.memberToBackup = () => switched(lead({ ...onBackups, startedOn: "pi (luna)" }));
    await ask("Now");
    expect(told(page)).toEqual({ done: [["pending", "@lead1 is set to its backup's Codex · GPT-5.6 · high (from next start)."]], failed: [] });
    // Refused: the host's words, and nothing said as done or waiting.
    answers.memberToBackup = () => ({ kind: "error", code: "refused", message: "a backup exchange is already pending" });
    await ask("Now");
    expect(told(page)).toEqual({ done: [], failed: ["a backup exchange is already pending"] });
    expect(asked()).toHaveLength(4);
    expect(words(page)).not.toMatch(/switched/i);
    // The control itself is kept.
    expect(words(button(card, "Switch lead1 to backup"))).toBe("Switch to backup");
  });

  it("names a worker's move by its tasks under way, asks when, and words each outcome from the host's reply (QM-A19)", async () => {
    const team = [chief(), member("w1", { running: true }), member("w1-backup", { backupOf: "w1" })];
    const tasks = [task("T-9", "w1", "working"), task("T-12", "w1", "waiting"), task("T-14", "w1", "lined"), task("T-15", "w1", "done"), task("T-16", "w1-backup", "working")];
    const move = (over: Partial<MoveView>): MoveView => ({ task: "T-9", to: "w1-backup", assignee: "w1", outcome: "blocked", ...over });
    const switched = (moves: MoveView[] | undefined): HostResponse => ({ kind: "board", reply: { reply: "memberSwitched", member: member("w1"), ...(moves ? { moves } : {}) } });
    const page = await drawn(settings(team, tasks));
    const card = slot(page, "w1");
    const label = "Move T-9 and T-12 to @w1-backup";
    // The control names what it would move; a worker has no seat to switch.
    expect(words(button(card, label))).toBe(label);
    expect([...card.querySelectorAll("button")].map(words)).not.toContain("Switch to backup");

    // After this turn: one waits, one was blocked. The asked-for backup and who has the task are each said.
    answers.memberToBackup = () => switched([
      move({ outcome: "afterTurn" }),
      move({ task: "T-12", outcome: "blocked", why: "its terminal did not confirm its stop" }),
    ]);
    await press(card, label);
    const asking = card.querySelector('[role="group"]')!;
    expect([asking.getAttribute("aria-label"), words(asking.querySelector("span"))]).toEqual([label, `${label}?`]);
    expect([...asking.querySelectorAll("button")].map(words)).toEqual(["After this turn", "Now", "Cancel"]);
    await press(card, "After this turn");
    expect(calls.filter((call) => call.call === "memberToBackup")).toEqual([{ call: "memberToBackup", name: "w1", now: false }]);
    expect(told(page)).toEqual({
      done: [["pending", "T-9 moves to @w1-backup after this turn; it is with @w1 until then."]],
      failed: ["T-12 was not moved to @w1-backup (blocked) and is with @w1: its terminal did not confirm its stop."],
    });

    // Now: moved, and the other not eligible. Only the move the host made is told as done.
    answers.memberToBackup = () => switched([
      move({ outcome: "moved", assignee: "w1-backup" }),
      move({ task: "T-12", outcome: "notEligible", why: "T-12 awaits your answer" }),
    ]);
    await press(card, label);
    await press(card, "Now");
    expect(calls.filter((call) => call.call === "memberToBackup")).toEqual([
      { call: "memberToBackup", name: "w1", now: false }, { call: "memberToBackup", name: "w1", now: true },
    ]);
    expect(told(page)).toEqual({
      done: [["ok", "Moved T-9 to @w1-backup."]],
      failed: ["T-12 was not moved to @w1-backup (not eligible) and is with @w1: T-12 awaits your answer."],
    });

    // Reported moved while the board has it elsewhere: both are said, and it is not a success.
    answers.memberToBackup = () => switched([move({ outcome: "moved", assignee: "w2" })]);
    await press(card, label);
    await press(card, "Now");
    expect(told(page)).toEqual({ done: [], failed: ["T-9: its move to @w1-backup was reported done, and the board has it with @w2."] });

    // No list at all: nothing was under way by the time the host looked. No move is made up.
    answers.memberToBackup = () => switched(undefined);
    await press(card, label);
    await press(card, "Now");
    expect(told(page)).toEqual({ done: [["pending", "@w1 has no current task to move."]], failed: [] });
    expect(words(page)).not.toMatch(/switched|rests for a while|cooldown|\d+ ?min/i);
  });

  it("counts a long move's tasks on its button and keeps each of them in its name, its tip and its question", async () => {
    const team = [chief(), member("w1", { running: true }), member("w1-backup", { backupOf: "w1" })];
    const page = await drawn(settings(team, [task("T-9", "w1", "working"), task("T-12", "w1", "waiting"), task("T-13", "w1", "queued")]));
    const full = "Move T-9, T-12 and T-13 to @w1-backup";
    const move = button(slot(page, "w1"), full);
    expect([words(move), move.getAttribute("aria-label"), move.title]).toEqual(["Move 3 tasks to @w1-backup", full, full]);
    await press(slot(page, "w1"), full);
    expect(words(slot(page, "w1").querySelector('[role="group"] span'))).toBe(`${full}?`);
    expect(calls.filter((call) => call.call === "memberToBackup")).toEqual([]);
  });

  it("gives an idle worker no move control, moves a resting one at once, and keeps a Lead's Switch to backup", async () => {
    const team = [
      member("chief", { role: "chief", tier: null }),
      member("lead1", { role: "lead", tier: null }),
      member("lead1-backup", { role: "lead", tier: null, backupOf: "lead1" }),
      member("w1"), member("w1-backup", { backupOf: "w1" }),
      member("w2", { tier: "complex" }), member("w2-backup", { tier: "complex", backupOf: "w2" }),
    ];
    // @w1 has nothing under way: a finished task and one still in line are not current work.
    const tasks = [task("T-1", "w1", "finished"), task("T-2", "w1", "lined"), task("T-3", "w2", "queued")];
    const page = await drawn(settings(team, tasks));
    expect(slot(page, "w1").querySelector('[aria-label^="Move "], [aria-label$="to backup"]')).toBeNull();
    // Its terminal is at rest, so there is no turn to wait for: the one press asks for the move now.
    answers.memberToBackup = () => ({
      kind: "board",
      reply: { reply: "memberSwitched", member: member("w2", { tier: "complex" }), moves: [{ task: "T-3", to: "w2-backup", assignee: "w2-backup", outcome: "moved" }] },
    });
    await press(slot(page, "w2"), "Move T-3 to @w2-backup");
    expect(slot(page, "w2").querySelector('[role="group"]')).toBeNull();
    expect(calls.filter((call) => call.call === "memberToBackup")).toEqual([{ call: "memberToBackup", name: "w2", now: true }]);
    expect(told(page)).toEqual({ done: [["ok", "Moved T-3 to @w2-backup."]], failed: [] });
    // A Lead swaps its seat in place and moves no task: its control is as it was, and its note is the host's reply.
    answers.memberToBackup = () => ({ kind: "board", reply: { reply: "memberSwitched", member: member("lead1", { role: "lead", tier: null, harness: "codex", model: "gpt-5.6", modelName: null, effort: null }) } });
    expect(slot(page, "lead1").querySelector('[aria-label^="Move "]')).toBeNull();
    await press(slot(page, "lead1"), "Switch lead1 to backup");
    expect(calls.filter((call) => call.call === "memberToBackup")).toContainEqual({ call: "memberToBackup", name: "lead1", now: true });
    expect(told(page)).toEqual({ done: [["ok", "@lead1 is now on its backup's Codex · gpt-5.6."]], failed: [] });
  });

  it("draws Settings again once as a board pause ends, and drops a cleared limit on refresh", async () => {
    atNow();
    const active = member("fe2", { role: "frontend", harness: "claude", model: "fable", modelName: "Fable", limit: pause("Model unavailable", NOW + 75_000) });
    const page = await drawn(settings([chief(), active]));
    const dialog = page.querySelector("dialog");
    const card = page.querySelector('.slot-card[data-member="fe2"]')!;
    expect(words(card)).toContain("Model unavailable · Board pause ends 15:01");
    expect(words(page.querySelector(".board-cooldowns"))).toBe("@fe2 · Fable Model unavailable · Board pause ends 15:01");
    // A clock time: half a minute on, not a word has changed.
    act(() => void vi.advanceTimersByTime(30_000));
    expect(words(card)).toContain("Model unavailable · Board pause ends 15:01");
    act(() => void vi.advanceTimersByTime(45_000));
    expect(page.querySelector(".board-cooldowns, .member-cooldown, [aria-label^='Try ']")).toBeNull();
    expect(words(card)).toContain("ready");
    await act(async () => root?.render(settings([chief(), { ...active, limit: pause("Model unavailable", NOW + 180_000) }])));
    expect(words(card)).toContain("Model unavailable · Board pause ends 15:03");
    await act(async () => root?.render(settings([chief(), member("fe2", { role: "frontend" })])));
    expect(page.querySelector("dialog")).toBe(dialog);
    expect(page.querySelector(".board-cooldowns, .member-cooldown, [aria-label^='Try ']")).toBeNull();
    expect(words(page)).not.toMatch(/Model unavailable|Board pause/);
    expect(calls.some((call) => call.call === "memberStart")).toBe(false);
    expect(vi.getTimerCount()).toBe(0);
  });

  // `LFG-A5`, `LFG-A6`: a Lead is fired as a worker is. While it or its backup holds work its Fire
  // is disabled, with the task that holds it named; free, it asks on its own card. The host decides:
  // what the board view cannot show is refused on the click, in the host's words.
  describe("lead-fire-guard", () => {
    const lead = (name: string, over: Partial<MemberView> = {}) => member(name, { role: "lead", tier: null, ...over });
    // A second standing Lead is always there: the old handover picker was offered only beside one.
    const leads = [chief(), lead("lead1"), lead("lead1-backup", { backupOf: "lead1" }), lead("lead2"), member("w1")];
    /** A task given under a Lead's feature. */
    const under = (feature: string, id: string, assignee: string | null, state: TaskView["state"]): TaskView => ({
      ...task(id, assignee, state),
      parentFeatureId: feature,
    });
    const show = (members: MemberView[], tasks: TaskView[]) => act(async () => root?.render(settings(members, tasks)));
    const fire = (page: HTMLElement, name: string) => button(slot(page, name), `Fire ${name}`);
    const fireBackup = (page: HTMLElement, name: string) => button(slot(page, name), `Fire the backup of ${name}`);
    const removes = () => calls.filter((call) => call.call === "memberRemove");
    const teamSlots = (page: HTMLElement) => [...page.querySelectorAll<HTMLElement>("fieldset.project-section")][1]!;
    /** Nothing of the old handover: no panel, no picker, and no form or select in Team slots at all. */
    const expectNoHandover = (page: HTMLElement) => {
      expect(page.querySelector(".staff-add-lead-fire, [aria-label^='Hand over work from']")).toBeNull();
      expect(teamSlots(page).querySelector("form, select, .slot-open-row")).toBeNull();
    };
    afterEach(() => {
      delete (HTMLElement.prototype as { scrollIntoView?: unknown }).scrollIntoView;
    });
    const HOLDS = "a Lead is fired once it holds no active or queued work";
    const OWNS = "a Lead is fired once its delegated tasks are finished or cancelled";

    it("disables Fire on a Lead in every state its feature holds it, names the task, and opens nothing", async () => {
      const page = await drawn(settings(leads));
      for (const state of ["queued", "working", "waiting", "lined", "reopened", "done"] as const) {
        await show(leads, [task("T-4", "lead1", state)]);
        expect([state, fire(page, "lead1").disabled, fire(page, "lead1").title]).toEqual([state, true, `lead1 holds T-4 still: ${HOLDS}`]);
        await press(slot(page, "lead1"), "Fire lead1");
        expect(page.querySelector(".slot-fire-confirm")).toBeNull();
        expectNoHandover(page);
        // Its idle backup is still fired alone, and another Lead is not held by it.
        expect([fireBackup(page, "lead1").disabled, fire(page, "lead2").disabled]).toEqual([false, false]);
      }
      // A feature not started, settled or cancelled holds no one.
      for (const state of ["backlog", "finished", "checked", "cancelled"] as const) {
        await show(leads, [task("T-4", "lead1", state)]);
        expect([state, fire(page, "lead1").disabled, fire(page, "lead1").title]).toEqual([state, false, "Fire @lead1"]);
      }
      expect(removes()).toEqual([]);
    });

    it("disables Fire on a Lead whose settled feature still has a delegated task open, until that task is settled", async () => {
      const page = await drawn(settings(leads));
      const shown = () => [fire(page, "lead1").disabled, fire(page, "lead1").title];
      for (const state of ["queued", "working", "waiting", "lined", "done", "reopened"] as const) {
        await show(leads, [task("T-1", "lead1", "finished"), under("T-1", "T-2", "w1", state)]);
        expect([state, ...shown()]).toEqual([state, true, `lead1 owns T-2 still: ${OWNS}`]);
        expect(fire(page, "lead2").disabled).toBe(false);
      }
      // However its own feature ended, the task given under it still holds its Lead.
      for (const ended of ["checked", "cancelled"] as const) {
        await show(leads, [task("T-1", "lead1", ended), under("T-1", "T-2", "w1", "working")]);
        expect([ended, ...shown()]).toEqual([ended, true, `lead1 owns T-2 still: ${OWNS}`]);
      }
      // Its own open feature is named before what was given under it.
      await show(leads, [under("T-1", "T-2", "w1", "working"), task("T-1", "lead1", "working")]);
      expect(shown()).toEqual([true, `lead1 holds T-1 still: ${HOLDS}`]);
      await press(slot(page, "lead1"), "Fire lead1");
      expect(page.querySelector(".slot-fire-confirm")).toBeNull();
      expectNoHandover(page);
      for (const state of ["finished", "checked", "cancelled", "backlog"] as const) {
        await show(leads, [task("T-1", "lead1", "finished"), under("T-1", "T-2", state === "backlog" ? null : "w1", state)]);
        expect([state, ...shown()]).toEqual([state, false, "Fire @lead1"]);
      }
      expect(removes()).toEqual([]);
    });

    it("disables Fire and Fire backup while a Lead's backup holds work, and fires the idle backup of a busy Lead alone", async () => {
      const page = await drawn(settings(leads, [task("T-5", "lead1-backup", "working")]));
      const card = slot(page, "lead1");
      const both = () => [fire(page, "lead1"), fireBackup(page, "lead1")].map((one) => [one.disabled, one.title]);
      const held = `lead1-backup holds T-5 still: ${HOLDS}`;
      expect(both()).toEqual([[true, held], [true, held]]);
      await press(card, "Fire lead1");
      await press(card, "Fire the backup of lead1");
      expect(page.querySelector(".slot-fire-confirm")).toBeNull();
      expectNoHandover(page);
      // A task the backup gave, still open under its settled feature.
      const owned = `lead1-backup owns T-6 still: ${OWNS}`;
      await show(leads, [task("T-5", "lead1-backup", "finished"), under("T-5", "T-6", "w1", "done")]);
      expect(both()).toEqual([[true, owned], [true, owned]]);
      // The Lead is busy and its backup is not: the backup alone is fired, with its own question.
      await show(leads, [task("T-4", "lead1", "working")]);
      expect(both()).toEqual([[true, `lead1 holds T-4 still: ${HOLDS}`], [false, "Fire @lead1-backup"]]);
      expect(removes()).toEqual([]);
      await press(card, "Fire the backup of lead1");
      expect(words(card.querySelector(".slot-fire-confirm span"))).toBe("Fire @lead1-backup?");
      await press(card, "Confirm fire the backup of lead1");
      expect(removes()).toStrictEqual([{ call: "memberRemove", name: "lead1-backup" }]);
      expect(told(page)).toEqual({ done: [[null, "Removed backup @lead1-backup."]], failed: [] });
    });

    it("sends the fire of a Lead held by what the board view cannot show, and shows the host's refusal in Team slots", async () => {
      // @w1's task was given by lead1 while it held no feature: nothing here links it to its Lead.
      const refused = `lead1 owns T-7 still: ${OWNS}`;
      answers.memberRemove = () => ({ kind: "error", code: "refused", message: refused });
      // jsdom scrolls nothing: what the dialog brings into view is recorded here.
      const broughtIntoView: [Element, unknown][] = [];
      HTMLElement.prototype.scrollIntoView = function (this: HTMLElement, how?: unknown) {
        broughtIntoView.push([this, how]);
      };
      const page = await drawn(settings(leads, [task("T-7", "w1", "working")]));
      const card = slot(page, "lead1");
      expect([fire(page, "lead1").disabled, fire(page, "lead1").title]).toEqual([false, "Fire @lead1"]);
      await press(card, "Fire lead1");
      expect(removes()).toEqual([]);
      await press(card, "Confirm fire lead1");
      expect(removes()).toStrictEqual([{ call: "memberRemove", name: "lead1" }]);
      expect(removes()[0]).not.toHaveProperty("handover_to");
      // The host's words, once, in Team slots: nothing is told as done, and the card is as it was.
      expect(told(page)).toEqual({ done: [], failed: [refused] });
      const alert = teamSlots(page).querySelector(":scope > .dialog-refusal[role=alert]")!;
      expect(words(alert)).toBe(refused);
      // It lands below the whole grid, far from a Lead's card: it is brought into view, once.
      expect(broughtIntoView).toEqual([[alert, { block: "center" }]]);
      expect(card.querySelector(".slot-fire-confirm")).toBeNull();
      expect(fire(page, "lead1").disabled).toBe(false);
      expectNoHandover(page);
    });

    it("asks on the card before firing a free Lead, says its backup leaves with it, and sends one fire with no handover", async () => {
      const page = await drawn(settings(leads));
      const card = slot(page, "lead1");
      expect([fire(page, "lead1").disabled, fire(page, "lead1").title]).toEqual([false, "Fire @lead1"]);
      await press(card, "Fire lead1");
      const asking = card.querySelector(".slot-fire-confirm")!;
      expect([asking.getAttribute("role"), asking.getAttribute("aria-label"), words(asking.querySelector("span"))]).toEqual([
        "group", "Confirm firing lead1", "Fire @lead1? Its backup @lead1-backup leaves with it.",
      ]);
      expect([...asking.querySelectorAll("button")].map((one) => [one.getAttribute("aria-label"), words(one)])).toEqual([
        ["Confirm fire lead1", "Yes, fire"], [null, "Cancel"],
      ]);
      expect(page.querySelectorAll(".slot-fire-confirm")).toHaveLength(1);
      expectNoHandover(page);
      expect(removes()).toEqual([]);
      await press(card, "Confirm fire lead1");
      expect(removes()).toStrictEqual([{ call: "memberRemove", name: "lead1" }]);
      expect(removes()[0]).not.toHaveProperty("handover_to");
      expect(told(page)).toEqual({ done: [[null, "Removed @lead1."]], failed: [] });
      expect(page.querySelector(".slot-fire-confirm")).toBeNull();
      expectNoHandover(page);
    });

    it("asks a free Lead without a backup the worker's own question, and fires it only on Yes", async () => {
      const page = await drawn(settings(leads));
      const card = slot(page, "lead2");
      await press(card, "Fire lead2");
      expect(words(card.querySelector(".slot-fire-confirm span"))).toBe("Fire @lead2?");
      expectNoHandover(page);
      await press(card, "Cancel");
      expect(card.querySelector(".slot-fire-confirm")).toBeNull();
      expect(removes()).toEqual([]);
      await press(card, "Fire lead2");
      await press(card, "Confirm fire lead2");
      expect(removes()).toStrictEqual([{ call: "memberRemove", name: "lead2" }]);
      expect(removes()[0]).not.toHaveProperty("handover_to");
      expect(told(page)).toEqual({ done: [[null, "Removed @lead2."]], failed: [] });
    });

    it("holds a worker's backup to the worker's rule on Fire backup, and says a worker's backup leaves with it", async () => {
      const workers = [chief(), member("w1"), member("w1-backup", { backupOf: "w1" })];
      const page = await drawn(settings(workers, [task("T-16", "w1-backup", "working")]));
      const card = slot(page, "w1");
      const both = () => [fire(page, "w1"), fireBackup(page, "w1")].map((one) => [one.disabled, one.title]);
      const held = "w1-backup still holds T-16: accept or cancel it before firing";
      expect(both()).toEqual([[true, held], [true, held]]);
      await press(card, "Fire the backup of w1");
      expect(card.querySelector(".slot-fire-confirm")).toBeNull();
      // The worker is busy and its backup is not: the backup alone can be fired.
      await show(workers, [task("T-4", "w1", "working")]);
      expect(both()).toEqual([[true, "w1 still holds T-4: accept or cancel it before firing"], [false, "Fire @w1-backup"]]);
      // Free, it asks as a Lead does.
      await show(workers, []);
      await press(card, "Fire w1");
      expect(words(card.querySelector(".slot-fire-confirm span"))).toBe("Fire @w1? Its backup @w1-backup leaves with it.");
      await press(card, "Confirm fire w1");
      expect(removes()).toStrictEqual([{ call: "memberRemove", name: "w1" }]);
    });
  });

  it("shows refusal inline inside the open Edit form and refreshes after partial save", async () => {
    const refusingBridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (request): Promise<HostResponse> => {
        if (request.op === "board" && request.call.call === "memberTier") {
          return { kind: "error", code: "refused", message: "critical worker is already held by @w2" };
        }
        return bridge.request(request);
      },
    };
    let refreshes = 0;
    const page = await drawn(
      <ProjectSettingsDialog bridge={refusingBridge} board={board(team)} onChanged={() => (refreshes += 1)} onClose={() => undefined} />,
    );
    await press(page, "Edit w1");
    const editForm = page.querySelector("tr[data-role='worker'] + tr.slot-open-row form.staff-add")!;
    set(field(page, "Tier of w1"), "critical");
    await press(editForm, "Save");
    // Alert sits directly inside the open inline form (not duplicated or hidden at modal bottom).
    expect(words(editForm.querySelector("[role=alert]"))).toBe("critical worker is already held by @w2");
    expect(page.querySelectorAll("[role=alert]").length).toBe(1);
    // `memberChange` succeeded before `memberTier` refused, so onChanged() still fires.
    expect(refreshes).toBe(1);
    // Cancelling clears the stale refusal.
    await press(editForm, "Cancel");
    expect(page.querySelector("[role=alert]")).toBeNull();
  });

  it("flushes teamNotify once when closing Project settings after multiple team edits", async () => {
    let closed = 0;
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team)} onChanged={() => undefined} onClose={() => (closed += 1)} />);
    await press(page, "Hire light tester");
    set(field(page, "Harness for the new team member"), "pi");
    await press(page.querySelector("tr.slot-open-row form")!, "Hire");
    await press(page, "Edit w1");
    set(field(page, "Tier of w1"), "complex");
    await press(page.querySelector("tr.slot-open-row form")!, "Save");
    // No teamNotify sent mid-edit.
    expect(calls.filter((call) => call.call === "teamNotify")).toEqual([]);
    await press(page, "Close");
    expect(closed).toBe(1);
    expect(calls.filter((call) => call.call === "teamNotify")).toEqual([{ call: "teamNotify" }]);
  });
});

describe("the dev window's made-up board", () => {
  it("holds each slot once", async () => {
    const { FIXTURE_BOARD } = await import("../host/fixture");
    const slots = FIXTURE_BOARD.members
      .filter((one) => one.backupOf === null && takesTasks(one.role))
      .map((one) => `${one.role} ${one.role === "designer" ? "" : one.tier}`);
    expect(slots.length).toBeGreaterThan(1);
    expect(new Set(slots).size).toBe(slots.length);
  });
});

describe("New project: the team's slots", () => {
  it("hires a member into a locked slot and adds a backup after it", async () => {
    const page = await drawn(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />);
    set(page.querySelector<HTMLInputElement>("input[name='directory']")!, "/work/p");
    set(field(page, "Harness for the Chief"), "pi");
    await press(page, "Hire complex reviewer");
    expect(page.querySelector("tr[data-role='reviewer'] + tr.slot-open-row fieldset")).not.toBeNull();
    expect(words(page.querySelector(".slot-open-row .slot-badge"))).toBe("Slot: complex reviewer");
    set(field(page, "Harness for worker 1"), "pi");
    // Held now: a card, with a backup to add.
    expect(words(cell(page, "complex reviewer"))).toContain("@r1");
    await press(page, "Add a backup for r1");
    set(field(page, "Harness for the backup of r1"), "pi");
    await press(page, "Start project");
    const started = calls.find((call) => call.call === "projectStart");
    expect(started && started.call === "projectStart" ? started.members.map((one) => [one.name, one.role, one.tier, one.backupOf]) : null).toEqual([
      ["chief", "chief", null, null],
      ["r1", "reviewer", "complex", null],
      ["r1-backup", "reviewer", null, "r1"],
    ]);
  });

  it("starts with every tier-less place empty and outside the tier table", async () => {
    const page = await drawn(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />);
    const { leads, designer } = expectTierlessOutsideTheTable(page);
    expect(heading(leads)).toBe("Leads 0/5");
    expect(heading(designer)).toBe("image designer 0/1");
    expect([...leads.querySelectorAll("button")].map((one) => one.getAttribute("aria-label"))).toEqual(["Hire lead"]);
    expect([...designer.querySelectorAll("button")].map((one) => one.getAttribute("aria-label"))).toEqual(["Hire image designer"]);
    expect(page.querySelector(".slot-open-row")).toBeNull();
  });

  it("drafts two Leads in one section outside the tier table, with one count and inline Hire and backup forms", async () => {
    const page = await drawn(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />);
    set(page.querySelector<HTMLInputElement>("input[name='directory']")!, "/work/p");
    set(field(page, "Harness for the Chief"), "pi");
    await press(page, "Hire lead");
    // The draft's form opens inside the Leads section, with every instance count still free.
    const leadsAtFirst = cell(page, "lead");
    expect(leadsAtFirst.querySelector(":scope > .slot-open-row fieldset")).not.toBeNull();
    expect(words(leadsAtFirst.querySelector(".slot-open-row .slot-badge"))).toBe("Slot: lead");
    expect(page.querySelector("select[aria-label='Tier of lead 1']")).toBeNull();
    set(field(page, "Harness for lead 1"), "pi");
    const counts = page.querySelectorAll<HTMLButtonElement>('[aria-label="Instances for lead 1"] .slot-count-btn');
    expect([...counts].map(words)).toEqual(["1×", "2×", "3×", "4×", "5×"]);
    await act(async () => counts[1]!.click());

    const { table, leads, designer } = expectTierlessOutsideTheTable(page);
    expect(heading(leads)).toBe("Leads 2/5");
    expect(hint(leads)).toBe("no tier · long-lived · one shared queue");
    // The count is the heading's alone: the cards and the free place repeat neither "2/5" nor "2×".
    expect(words(leads.querySelector(".slot-band-head")).match(/2\/5/g)).toHaveLength(1);
    expect(words(leads.querySelector(".slot-band-cards"))).not.toMatch(/2\/5|2×/);
    expect([...leads.querySelectorAll(".slot-band-cards > .slot-card .member-name")].map(words)).toEqual(["@lead1", "@lead2"]);
    // Drafts are removed, not fired; each may take a backup; the next free place has no second count.
    expect([...leads.querySelectorAll(".slot-card .slot-fire")].map((one) => one.getAttribute("aria-label"))).toEqual(["Remove lead1", "Remove lead2"]);
    expect(words(button(leads, "Hire another lead"))).toBe("+ Hire");
    expect(leads.querySelector(".slot-band-cards > .slot-empty:last-child button[aria-label='Hire another lead']")).not.toBeNull();
    expect(page.querySelectorAll(".slot-open-row")).toHaveLength(1);
    expect(table.querySelector(".slot-open-row")).toBeNull();
    expect(heading(designer)).toBe("image designer 0/1");

    // A backup for the second Lead opens in the Leads section too.
    await press(leads, "Add a backup for lead2");
    expect(leads.querySelector(":scope > .slot-open-row [aria-label='Harness for the backup of lead2']")).not.toBeNull();
    expect(page.querySelectorAll(".slot-open-row")).toHaveLength(1);
    expect(table.querySelector(".slot-open-row")).toBeNull();
    set(field(page, "Harness for the backup of lead2"), "pi");
    expect(words(leads.querySelector(".slot-card[data-member='lead2']"))).toContain("backup @lead2-backup");

    // The image designer is drafted in its own section below the table; a worker still opens under its row.
    await press(designer, "Hire image designer");
    expect(words(cell(page, "image designer").querySelector(":scope > .slot-open-row .slot-badge"))).toBe("Slot: image designer");
    expect(heading(cell(page, "image designer"))).toBe("image designer 1/1");
    expect(cell(page, "image designer").querySelector("button[aria-label^='Hire']")).toBeNull();
    await press(page, "Hire standard worker");
    expect(page.querySelector("tr[data-role='worker'] + tr.slot-open-row fieldset")).not.toBeNull();
    expect(page.querySelectorAll(".slot-band .slot-open-row")).toHaveLength(0);
    expectTierlessOutsideTheTable(page);

    // The image designer was drafted first among the taking roles, so the worker is the second.
    set(field(page, "Harness for worker 2"), "pi");
    await press(page, "Start project");
    const started = calls.find((call) => call.call === "projectStart");
    expect(started && started.call === "projectStart" ? started.members.map((one) => [one.name, one.role, one.tier, one.backupOf]) : null).toEqual([
      ["chief", "chief", null, null],
      ["lead1", "lead", null, null],
      ["lead2", "lead", null, null],
      ["lead2-backup", "lead", null, "lead2"],
      ["d1", "designer", null, null],
      ["w1", "worker", "standard", null],
    ]);
  });
});

describe("Architect / Advisor: one role, one row of slots", () => {
  /** A member the host still names an Advisor, and one it projects to Architect with the stored word beside it. */
  const legacy = [
    member("chief", { role: "chief", tier: null }),
    member("ar1", { role: "architect", tier: "complex" }),
    member("ad1", { role: "advisor", tier: "complex" }),
    member("ad2", { role: "architect", storedRole: "advisor", tier: "light" }),
  ];

  it("offers one row for the role in both dialogs, named in full, and no Advisor row or choice", async () => {
    for (const page of [
      await drawn(<ProjectSettingsDialog bridge={bridge} board={board(legacy)} onChanged={() => undefined} onClose={() => undefined} />),
      await drawn(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />),
    ]) {
      const rows = [...page.querySelectorAll<HTMLTableRowElement>("table.slots tbody tr[data-role]")];
      expect(rows.map((row) => row.getAttribute("data-role"))).toEqual(TIERED_ROWS);
      expect(rows.map((row) => words(row.querySelector("th[scope='row']")))).toEqual([
        "worker",
        "frontend designer",
        "architect / advisor",
        "reviewer",
        "tester",
      ]);
      expect(page.querySelector("[data-role='advisor'], [aria-label$='advisor slot']:not([aria-label*='architect'])")).toBeNull();
      expect(button(page, "Hire critical architect / advisor")).toBeTruthy();
    }
  });

  it("holds a member hired as an Advisor in the Architect / Advisor slot of its tier, with what it was hired as said and never chosen", async () => {
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(legacy)} onChanged={() => undefined} onClose={() => undefined} />);
    // One pool for the tier: the Architect and the Advisor are counted together.
    const complex = cell(page, "complex architect / advisor");
    expect([...complex.querySelectorAll(".slot-holder")].map((card) => card.getAttribute("data-member"))).toEqual(["ar1", "ad1"]);
    expect(words(complex.querySelector(".slot-count"))).toBe("2× 2/5");
    expect(words(button(complex, "Hire another complex architect / advisor"))).toBe("+ Hire (2/5)");
    const said = (name: string) => words(page.querySelector(`.slot-holder[data-member='${name}'] .slot-hired-as`));
    expect(said("ar1")).toBe("");
    expect(said("ad1")).toBe("hired as advisor");
    expect(said("ad2")).toBe("hired as advisor");
    const note = page.querySelector<HTMLElement>(".slot-holder[data-member='ad2'] .slot-hired-as")!;
    expect(note.title).toBe("Hired as an Advisor before the Architect and Advisor roles became one. It works as an Architect / Advisor.");
    expect(note.closest("button, select, label")).toBeNull();
    expect(cell(page, "light architect / advisor").querySelector(".slot-holder")?.getAttribute("data-member")).toBe("ad2");

    // Edited like any other of its slot: the role as a badge, no way to pick Advisor or Architect.
    await press(complex, "Edit ad1");
    const form = page.querySelector("tr[data-role='architect'] + tr.slot-open-row form")!;
    expect(words(form.querySelector(".slot-badge"))).toBe("Role: architect / advisor");
    expect(form.querySelector("select[aria-label^='Role of']")).toBeNull();
    expect((field(page, "Tier of ad1") as HTMLSelectElement).value).toBe("complex");
  });

  it("counts both words toward the one limit: five in a tier hides Hire, whichever they were hired as", async () => {
    const five = [
      ...["ar1", "ar2", "ar3"].map((name) => member(name, { role: "architect" as const })),
      ...["ad1", "ad2"].map((name) => member(name, { role: "advisor" as const })),
    ];
    const page = await drawn(
      <ProjectSettingsDialog
        bridge={bridge}
        board={board([member("chief", { role: "chief", tier: null }), ...five])}
        onChanged={() => undefined}
        onClose={() => undefined}
      />,
    );
    const slot = cell(page, "standard architect / advisor");
    expect(words(slot.querySelector(".slot-count"))).toBe("5× 5/5");
    expect(slot.querySelector("button[aria-label^='Hire']")).toBeNull();
    expect(slot.querySelector(".slot-over")).toBeNull();
  });
});

describe("a backup and a member's slot, beyond the team's slots", () => {
  const team = [
    member("w1", {}),
    member("w1-backup", { backupOf: "w1" }),
    member("r2", { role: "reviewer", tier: "complex" }),
  ];

  it("say a backup is one, and a member's slot", () => {
    expect(roleWords(team[0]!)).toBe("standard worker");
    expect(roleWords(team[1]!)).toBe("backup of w1 (standard worker)");
    expect(roleWords(team[2]!)).toBe("complex reviewer");
  });
});

describe("multi-instance role × tier slots (1×–5×)", () => {
  const flush = async (turns = 4) => {
    for (let i = 0; i < turns; i += 1) {
      await act(async () => {
        await Promise.resolve();
      });
    }
  };
  const click = async (el: HTMLElement) => {
    await act(async () => {
      el.click();
    });
    await flush();
  };

  it("expands numbered and model-derived handles uniquely within 32 chars and caps at 5", () => {
    expect(expandInstanceNames("w1", 4, ["w2"])).toEqual(["w1", "w3", "w4", "w5"]);
    expect(expandInstanceNames("gpt-6-2-astra", 3, [])).toEqual(["gpt-6-2-astra", "gpt-6-2-astra-2", "gpt-6-2-astra-3"]);
    expect(expandInstanceNames("w1", 9, [])).toHaveLength(5);
    const longBase = "a".repeat(32);
    const expanded = expandInstanceNames(longBase, 3, []);
    expect(expanded.every((name) => name.length <= 32)).toBe(true);
    expect(new Set(expanded).size).toBe(3);
  });

  it("hires 3× instances at once in ProjectSettingsDialog, caps remaining choices, and hides + Hire at 5/5", async () => {
    const sent: BoardCall[] = [];
    const customBridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op === "board") {
          sent.push(req.call);
          if (req.call.call === "memberAdd") {
            return {
              kind: "board",
              reply: {
                reply: "member",
                member: member(req.call.name, {
                  role: req.call.role,
                  tier: req.call.tier,
                  harness: req.call.harness,
                  model: req.call.model,
                }),
              },
            };
          }
        }
        return bridge.request(req);
      },
    };
    const twoWorkers = [member("chief", { role: "chief", tier: null }), member("w1", {}), member("w2", {})];
    const page = await drawn(
      <ProjectSettingsDialog bridge={customBridge} board={board(twoWorkers)} onChanged={() => undefined} onClose={() => undefined} />,
    );
    // Occupied slot with 2/5 offers + Hire (2/5), capped at 1×..3× (5 - 2 = 3 remaining).
    await click(button(page, "Hire another standard worker"));
    const choices = [...page.querySelectorAll(".slot-count-btn")].map(words);
    expect(choices).toEqual(["1×", "2×", "3×"]);
    await click(page.querySelectorAll<HTMLButtonElement>(".slot-count-btn")[2]!);
    expect(words(page.querySelector(".slot-names-preview"))).toContain("@w3, @w4, @w5");
    const submit = page.querySelector<HTMLButtonElement>('form.staff-add button[type="submit"]')!;
    expect(words(submit)).toBe("Hire 3×");
    await act(async () => {
      submit.form?.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await flush();
    const added = sent.filter((c): c is Extract<BoardCall, { call: "memberAdd" }> => c.call === "memberAdd");
    expect(added.map((c) => c.name)).toEqual(["w3", "w4", "w5"]);
    expect(added.every((c) => c.role === "worker" && c.tier === "standard")).toBe(true);
    expect(words(page)).toContain("Hired 3 instances: @w3, @w4, @w5.");

    // Full slot (5/5) hides + Hire button.
    const fiveWorkers = [
      member("chief", { role: "chief", tier: null }),
      ...["w1", "w2", "w3", "w4", "w5"].map((name) => member(name, {})),
    ];
    const fullPage = await drawn(
      <ProjectSettingsDialog bridge={customBridge} board={board(fiveWorkers)} onChanged={() => undefined} onClose={() => undefined} />,
    );
    const fullCell = cell(fullPage, "standard worker");
    expect(words(fullCell.querySelector(".slot-count"))).toBe("5× 5/5");
    expect(fullCell.querySelector('button[aria-label="Hire another standard worker"]')).toBeNull();
  });

  it("keeps every member of a slot over its limit: the true count, each to edit, move or fire, and no Hire", async () => {
    // Seven standard workers, from before the limit of five: none is hidden or asked to leave.
    const names = ["w1", "w2", "w3", "w4", "w5", "w6", "w7"];
    const crowded = [member("chief", { role: "chief", tier: null }), ...names.map((name) => member(name, {}))];
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(crowded)} onChanged={() => undefined} onClose={() => undefined} />);
    const slot = cell(page, "standard worker");
    expect(words(slot.querySelector(".slot-count"))).toBe("7× 7/5");
    expect([...slot.querySelectorAll(".slot-holder")].map((card) => card.getAttribute("data-member"))).toEqual(names);
    expect(words(slot.querySelector(".slot-over[role='note']"))).toBe(
      "7 here, over the limit of 5. All of them stay as they are; no more can be hired in this slot.",
    );
    expect(slot.querySelector("button[aria-label^='Hire']")).toBeNull();
    for (const name of names) {
      expect(button(slot, `Edit ${name}`).disabled).toBe(false);
      expect(button(slot, `Fire ${name}`).disabled).toBe(false);
    }
    // A slot under its limit says nothing of the kind.
    expect(cell(page, "complex worker").querySelector(".slot-over")).toBeNull();

    // One of them moves to a tier with room: its own tier stays choosable, though over its limit.
    await click(button(slot, "Edit w7"));
    const tier = field(page, "Tier of w7") as HTMLSelectElement;
    expect([...tier.options].map((option) => [words(option), option.disabled])).toEqual([
      ["critical", false],
      ["complex", false],
      ["standard", false],
      ["light", false],
    ]);
    set(tier, "light");
    await click(button(page.querySelector("tr.slot-open-row form")!, "Save"));
    expect(calls.filter((call) => call.call === "memberTier")).toEqual([{ call: "memberTier", name: "w7", tier: "light" }]);
  });

  it("offers a member no move to a tier that is full for its role", async () => {
    const full = ["c1", "c2", "c3", "c4", "c5"].map((name) => member(name, { tier: "complex" }));
    const page = await drawn(
      <ProjectSettingsDialog
        bridge={bridge}
        board={board([member("chief", { role: "chief", tier: null }), member("w1", {}), ...full])}
        onChanged={() => undefined}
        onClose={() => undefined}
      />,
    );
    await click(button(page, "Edit w1"));
    const tier = field(page, "Tier of w1") as HTMLSelectElement;
    expect([...tier.options].map((option) => [words(option), option.disabled])).toEqual([
      ["critical", false],
      ["complex · full", true],
      ["standard", false],
      ["light", false],
    ]);
  });

  it("previews and submits 4× instances in NewProjectDialog and decrements when firing one preview card", async () => {
    const sent: BoardCall[] = [];
    const customBridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        if (req.op === "board") {
          sent.push(req.call);
          if (req.call.call === "projectStart") {
            return {
              kind: "board",
              reply: {
                reply: "projectStarted",
                project: { slug: "demo", name: "Demo", dir: "/tmp/demo", description: null, paused: false },
                chief_failed: null,
                not_started: [],
              },
            };
          }
        }
        return bridge.request(req);
      },
    };
    const page = await drawn(<NewProjectDialog bridge={customBridge} onStarted={() => undefined} onClose={() => undefined} />);
    await click(button(page, "Hire standard worker"));
    const pickerBtns = page.querySelectorAll<HTMLButtonElement>('[aria-label="Instances for worker 1"] .slot-count-btn');
    expect([...pickerBtns].map(words)).toEqual(["1×", "2×", "3×", "4×", "5×"]);
    await click(pickerBtns[3]!);
    const workerCell = cell(page, "standard worker");
    expect([...workerCell.querySelectorAll(".slot-holder .member-name")].map(words)).toEqual(["@w1", "@w2", "@w3", "@w4"]);
    expect(words(workerCell.querySelector(".slot-count"))).toBe("4× 4/5");

    // Removing one preview card decrements from 4× to 3×.
    await click(button(workerCell, "Remove w4"));
    expect([...workerCell.querySelectorAll(".slot-holder .member-name")].map(words)).toEqual(["@w1", "@w2", "@w3"]);

    const dirInput = page.querySelector<HTMLInputElement>('input[name="directory"]')!;
    const setVal = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
    await act(async () => {
      setVal?.call(dirInput, "/tmp/demo");
      dirInput.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const form = page.querySelector<HTMLFormElement>("form.dialog-form")!;
    await act(async () => {
      form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    await flush();
    const startCall = sent.find((c): c is Extract<BoardCall, { call: "projectStart" }> => c.call === "projectStart");
    expect(startCall?.members.filter((m) => m.role === "worker").map((m) => m.name)).toEqual(["w1", "w2", "w3"]);
  });
});
