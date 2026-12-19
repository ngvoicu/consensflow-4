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
import type { MemberView } from "../bindings/MemberView";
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
    if (call.call === "memberAdd") {
      const { name, role, harness, model, effort, args, tier } = call;
      return { kind: "board", reply: {
        reply: "member", member: member(name, { role, harness, model, effort, modelName: model, args, tier }),
      } };
    }
    if (call.call === "memberChange") {
      return { kind: "board", reply: { reply: "memberChanged", member: { ...member(call.name), harness: call.harness, model: call.model, effort: call.effort } } };
    }
    if (call.call === "memberRemove") {
      return {
        kind: "board",
        reply: {
          reply: "memberRemoved",
          name: call.name,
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
  availability: { state: "available" },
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
    member("w2", { stopped: true, availability: { state: "stopped" } }),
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

  it("shows each Lead once above the table and keeps Hire and Fire in its section", async () => {
    const twoLeads = [
      member("chief", { role: "chief", tier: null }),
      member("lead1", { role: "lead", tier: null, running: true }),
      member("lead2", { role: "lead", tier: null, stopped: true, availability: { state: "stopped" } }),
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
    expect(words(leadCards[0]!)).toContain("Pi · openai/luna · low");
    expect(words(leadCards[0]!)).toContain("running");
    expect(words(leadCards[1]!)).toContain("stopped");
    const tools = (card: Element) => [...card.querySelectorAll(".slot-tools button")].map((one) => one.getAttribute("aria-label"));
    expect(tools(leadCards[0]!)).toEqual(["Edit lead1", "Switch lead1"]);
    expect(tools(leadCards[1]!)).toEqual(["Edit lead2", "Switch lead2"]);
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

    const asked = (card: Element) => words(card.querySelector(".slot-fire-confirm span"));
    await press(leads, "Fire lead2");
    expect(asked(leadCards[1]!)).toBe("Fire @lead2?");
    await press(leads, "Fire lead1");
    expect(asked(leadCards[0]!)).toBe("Fire @lead1?");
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

  it("shows a raised holder card with top-right Fire, status, and disables Fire with refusal reason when busy", async () => {
    const busyTasks = [task("T-4", "w1", "working")];
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team, busyTasks)} onChanged={() => undefined} onClose={() => undefined} />);
    const worker = cell(page, "standard worker");
    expect([...worker.querySelectorAll(".slot-holder .member-name")].map(words)).toEqual(["@w1", "@w2"]);
    expect(words(worker.querySelector(".slot-count"))).toBe("2× 2/5");
    expect(worker.querySelector('button[aria-label="Hire another standard worker"]')).not.toBeNull();
    const w1 = worker.querySelector(".slot-holder");
    expect(words(w1)).toContain("Pi · openai/luna · low");
    expect(words(w1)).toContain("busy on T-4");
    expect(words(w1)).not.toMatch(/backup/i);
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
    expect(calls.filter((call) => call.call === "memberRemove")).toEqual([{ call: "memberRemove", name: "r2" }]);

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

  it("hires tier-less Leads inside Team slots", async () => {
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team)} onChanged={() => undefined} onClose={() => undefined} />);
    await press(page, "Hire lead");
    set(field(page, "Harness for the new team member"), "pi");
    await press(page.querySelector("form.staff-add")!, "Hire");
    expect(calls.filter((call) => call.call === "memberAdd")).toMatchObject([{ role: "lead", tier: null }]);
  });

  const clockAt = (hour: number, minute: number) => new Date(2027, 0, 13, hour, minute).getTime();
  const NOW = clockAt(15, 0);
  const atNow = () => vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"], now: NOW });
  const settings = (members: MemberView[], tasks: TaskView[] = [], paused = false) => (
    <ProjectSettingsDialog
      bridge={bridge} board={{ ...board(members, tasks), project: { ...board([]).project, paused } }}
      onChanged={() => undefined} onClose={() => undefined}
    />
  );
  const chief = () => member("chief", { role: "chief", tier: null });
  /** A member's own card: a slot's holder, or a Leadership card. */
  const slot = (page: HTMLElement, name: string) => page.querySelector<HTMLElement>(`:is(.slot-card, .leader-card)[data-member="${name}"]`)!;
  const told = (page: HTMLElement) => ({
    done: [...page.querySelectorAll('.dialog-note[role="status"]')].map((one) => [one.getAttribute("data-tone"), words(one)]),
    failed: [...page.querySelectorAll('.dialog-refusal[role="alert"]')].map(words),
  });
  const started = (shown: MemberView, failed: string | null = null): HostResponse => ({ kind: "board", reply: { reply: "memberStarted", member: shown, failed } });

  const blocked = (change: Partial<Extract<MemberView["availability"], { state: "blocked" }>> = {}): MemberView["availability"] => ({
    state: "blocked", kind: "usage", key: { incident: 19, version: 7 }, sinceMs: NOW, actions: ["tryAgain"], ...change,
  });

  it("uses the current block once per card, with a local retry time and no technical detail", async () => {
    atNow();
    const page = await drawn(settings([
      chief(),
      member("w1", {
        availability: blocked({ task: "T-9", retryAtMs: clockAt(15, 30) }),
        limit: { kind: "usage", heading: "Technical provider diagnostic", atMs: NOW },
      }),
      member("w2", { availability: blocked({ kind: "credit", actions: ["verifyAccess"] }) }),
      member("lead1", { role: "lead", tier: null, availability: blocked({ actions: ["switch"] }) }),
    ], [task("T-9", "w1", "working")]));
    expect(words(slot(page, "w1"))).toContain("Blocked · Usage limit reached · T-9 · Retry at 15:30");
    expect(words(slot(page, "w1"))).not.toMatch(/busy|ready|running|technical/i);
    expect(words(slot(page, "w2"))).toContain("Blocked · Credits exhausted");
    expect(words(slot(page, "w2"))).not.toMatch(/Try again|Retry at|T-9/);
    expect(words(slot(page, "lead1"))).not.toMatch(/ready|Try again/i);
    expect(button(slot(page, "lead1"), "Switch lead1")).toBeTruthy();
    expect(page.querySelector(".board-cooldowns")).toBeNull();
    expect(page.querySelectorAll('[aria-label^="Try @"]')).toHaveLength(1);
  });

  it("sends the exact owner claim and never treats a receipt as verified access", async () => {
    const who = member("w1", { availability: blocked({ task: "T-4" }) });
    const retrying = member("w1", { availability: blocked({ task: "T-4", retrying: true }) });
    answers.memberRetry = () => ({ kind: "board", reply: { reply: "member", member: retrying } });
    const page = await drawn(settings([chief(), who]));
    await press(slot(page, "w1"), "Try @w1 again now");
    expect(calls.filter((c) => c.call === "memberRetry" || c.call === "memberStart")).toEqual([
      { call: "memberRetry", name: "w1", key: { incident: 19, version: 7 } },
    ]);
    expect(told(page)).toEqual({ done: [[null, "Retry requested for @w1."]], failed: [] });
    await act(async () => root?.render(settings([chief(), retrying])));
    expect(words(slot(page, "w1"))).toContain("Blocked · Usage limit reached · T-4 · Retrying");
    expect(words(slot(page, "w1"))).not.toMatch(/Try again|ready/i);
    await act(async () => root?.render(settings([chief(), member("w1")])));
    expect(words(slot(page, "w1"))).toContain("ready");
    expect(words(slot(page, "w1"))).not.toContain("Blocked");
  });

  it("keeps a stale retry refusal visible and uses the updated key on a new explicit click", async () => {
    const owner = (version: number) => member("chief", { role: "chief", tier: null, availability: blocked({key: {incident: 5, version}}) });
    const page = await drawn(settings([owner(1)]));
    answers.memberRetry = () => ({ kind: "error", code: "refused", message: "Block changed." });
    await press(page, "Try @chief again now");
    expect(told(page)).toEqual({done: [], failed: ["Block changed."]});
    await act(async () => root?.render(settings([owner(2)])));
    expect(calls.filter((c) => c.call === "memberRetry")).toHaveLength(1);
    await press(page, "Try @chief again now");
    expect(calls.filter((c) => c.call === "memberRetry")).toEqual([
      {call: "memberRetry", name: "chief", key: {incident: 5, version: 1}},
      {call: "memberRetry", name: "chief", key: {incident: 5, version: 2}},
    ]);
  });

  it("honors stopped, paused, stopping and unavailable actions, including in the standing seat editor", async () => {
    const team = [
      member("chief", { role: "chief", tier: null, availability: blocked({ actions: [] }) }),
      member("lead1", { role: "lead", tier: null, availability: { state: "stopping", task: "T-2", to: "lead2" } }),
      member("w1", { stopped: true, availability: { state: "stopped" } }),
      member("w2", { availability: { state: "paused" } }),
      member("w3", { availability: blocked({ actions: ["reassign"] }) }),
    ];
    const page = await drawn(settings(team));
    expect(words(slot(page, "w1"))).toContain("stopped");
    expect(words(slot(page, "w2"))).toContain("paused");
    expect(words(slot(page, "lead1"))).toContain("Stopping · T-2 · Moving to @lead2");
    expect(page.querySelector('[aria-label^="Try @"], [aria-label^="Switch "]')).toBeNull();
    await press(page, "Edit chief");
    expect(page.querySelector(".staff-add")?.textContent).not.toContain("Switch");
    await act(async () => root?.render(settings([member("w4", {availability: blocked()})], [], true)));
    expect(page.querySelector('[aria-label^="Try @"]')).toBeNull();
  });

  it("keeps the existing temporary pause action distinct from a quota retry and reports a failed start", async () => {
    atNow();
    const seat = member("w1", { availability: { state: "resting", kind: "model", untilMs: clockAt(15, 32) } });
    const page = await drawn(settings([chief(), seat]));
    expect(words(slot(page, "w1"))).toContain("Model unavailable · Paused until 15:32");
    answers.memberStart = () => started(seat, "no terminal");
    await press(page, "Try @w1 again now");
    expect(calls.filter((c) => c.call === "memberRetry" || c.call === "memberStart")).toEqual([{ call: "memberStart", name: "w1" }]);
    expect(told(page)).toEqual({ done: [], failed: ["@w1 failed to start: no terminal"] });
  });

  it("keeps live rate errors separate from durable blocks", async () => {
    const rate = member("w3", { running: true, limit: { kind: "rate", task: "T-9", heading: "Provider detail" } });
    const page = await drawn(settings([chief(), rate], [task("T-9", "w3", "working")]));
    expect(words(slot(page, "w3"))).toContain("Rate limited · T-9");
    expect(words(slot(page, "w3"))).not.toMatch(/Blocked|Provider detail|ready/i);
    answers.memberStart = () => started(rate);
    await press(page, "Try @w3 again now");
    expect(calls.filter((c) => c.call === "memberRetry" || c.call === "memberStart")).toEqual([{ call: "memberStart", name: "w3" }]);
    expect(words(page)).not.toMatch(/restarted|recovered/i);
  });

  it("prevents a second local retry while waiting for the host receipt", async () => {
    const who = member("w1", { availability: blocked() });
    let finish!: (answer: HostResponse) => void;
    const pending = new Promise<HostResponse>((resolve) => { finish = resolve; });
    const local: Bridge = {
      ...bridge,
      request: async (req) => {
        if (req.op !== "board" || req.call.call !== "memberRetry") return bridge.request(req);
        calls.push(req.call);
        return pending;
      },
    };
    const page = await drawn(<ProjectSettingsDialog bridge={local} board={board([chief(), who])} onChanged={() => undefined} onClose={() => undefined} />);
    const retry = button(page, "Try @w1 again now");
    await act(async () => retry.click());
    expect(retry.disabled).toBe(true);
    await act(async () => retry.click());
    expect(calls.filter((c) => c.call === "memberRetry")).toHaveLength(1);
    await act(async () => finish({ kind: "error", code: "refused", message: "Block changed." }));
    expect(retry.disabled).toBe(false);
    expect(words(page)).toContain("Block changed.");
  });

  it("prevents a stale open form hiring a sixth member after a board update", async () => {
    const team = [chief(), ...["w1", "w2", "w3", "w4"].map((name) => member(name))];
    const page = await drawn(settings(team));
    await press(page, "Hire another standard worker");
    set(field(page, "Harness for the new team member"), "pi");
    await act(async () => root?.render(settings([...team, member("w5")])));
    const form = page.querySelector<HTMLFormElement>("tr.slot-open-row form")!;
    expect(words(form)).toContain("This slot is full");
    expect(form.querySelector<HTMLButtonElement>('[type="submit"]')?.disabled).toBe(true);
    await act(async () => { form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
    expect(calls.filter((c) => c.call === "memberAdd")).toHaveLength(0);
  });

  it("keeps converted names independent, including a member who holds work", async () => {
    const team = [chief(), member("w1"), member("w1-backup", { harness: "codex" })];
    const page = await drawn(settings(team, [task("T-52", "w1-backup", "working")]));
    expect(words(cell(page, "standard worker").querySelector(".slot-count"))).toBe("2× 2/5");
    expect(words(slot(page, "w1-backup"))).toContain("Codex");
    expect(button(page, "Fire w1-backup").disabled).toBe(true);
    expect(page.querySelector('[aria-label*="to backup"], [aria-label*="a backup"]')).toBeNull();
    await press(page, "Fire w1");
    expect(words(slot(page, "w1").querySelector(".slot-fire-confirm span"))).toBe("Fire @w1?");
    await press(page, "Confirm fire w1");
    expect(calls.filter((call) => call.call === "memberRemove")).toStrictEqual([{call: "memberRemove", name: "w1"}]);
  });

  describe("lead-fire-guard", () => {
    const lead = (name: string, over: Partial<MemberView> = {}) => member(name, { role: "lead", tier: null, ...over });
    // A second standing Lead is always there: the old handover picker was offered only beside one.
    const leads = [chief(), lead("lead1"), lead("lead2"), member("w1")];
    /** A task given under a Lead's feature. */
    const under = (feature: string, id: string, assignee: string | null, state: TaskView["state"]): TaskView => ({
      ...task(id, assignee, state),
      parentFeatureId: feature,
    });
    const show = (members: MemberView[], tasks: TaskView[]) => act(async () => root?.render(settings(members, tasks)));
    const fire = (page: HTMLElement, name: string) => button(slot(page, name), `Fire ${name}`);
    const removes = () => calls.filter((call) => call.call === "memberRemove");
    const teamSlots = (page: HTMLElement) => [...page.querySelectorAll<HTMLElement>("fieldset.project-section")].find((section) => section.querySelector("legend")?.textContent === "Team slots")!;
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
        expect(fire(page, "lead2").disabled).toBe(false);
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

    it("blocks confirmation if a Lead gets work while the question is open", async () => {
      const page = await drawn(settings(leads));
      await press(page, "Fire lead1");
      await show(leads, [task("T-11", "lead1", "working")]);
      expect(button(page, "Confirm fire lead1").disabled).toBe(true);
      await press(page, "Confirm fire lead1");
      expect(removes()).toEqual([]);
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

    it("asks on the card before firing a free Lead and sends one fire with no handover", async () => {
      const page = await drawn(settings(leads));
      const card = slot(page, "lead1");
      expect([fire(page, "lead1").disabled, fire(page, "lead1").title]).toEqual([false, "Fire @lead1"]);
      await press(card, "Fire lead1");
      const asking = card.querySelector(".slot-fire-confirm")!;
      expect([asking.getAttribute("role"), asking.getAttribute("aria-label"), words(asking.querySelector("span"))]).toEqual([
        "group", "Confirm firing lead1", "Fire @lead1?",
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

    it("fires only the selected Lead after explicit confirmation", async () => {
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
      .filter((one) => takesTasks(one.role))
      .map((one) => `${one.role} ${one.role === "designer" ? "" : one.tier}`);
    expect(slots.length).toBeGreaterThan(1);
    expect(new Set(slots).size).toBe(slots.length);
  });
});

describe("New project: the team's slots", () => {
  it("hires two independent members in the same slot", async () => {
    const page = await drawn(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />);
    set(page.querySelector<HTMLInputElement>("input[name='directory']")!, "/work/p");
    set(field(page, "Harness for the Chief"), "pi");
    await press(page, "Hire complex reviewer");
    expect(page.querySelector("tr[data-role='reviewer'] + tr.slot-open-row fieldset")).not.toBeNull();
    expect(words(page.querySelector(".slot-open-row .slot-badge"))).toBe("Slot: complex reviewer");
    set(field(page, "Harness for worker 1"), "pi");
    expect(words(cell(page, "complex reviewer"))).toContain("@r1");
    await press(page, "Hire another complex reviewer");
    set(field(page, "Harness for worker 2"), "codex");
    await press(page, "Start project");
    const started = calls.find((call) => call.call === "projectStart");
    expect(started && started.call === "projectStart" ? started.members.map((one) => [one.name, one.role, one.tier]) : null).toEqual([
      ["chief", "chief", null],
      ["r1", "reviewer", "complex"],
      ["r2", "reviewer", "complex"],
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

  it("drafts independent Leads in one section outside the tier table with inline Hire", async () => {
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
    expect([...leads.querySelectorAll(".slot-card .slot-fire")].map((one) => one.getAttribute("aria-label"))).toEqual(["Remove lead1", "Remove lead2"]);
    expect(words(button(leads, "Hire another lead"))).toBe("+ Hire");
    expect(leads.querySelector(".slot-band-cards > .slot-empty:last-child button[aria-label='Hire another lead']")).not.toBeNull();
    expect(page.querySelectorAll(".slot-open-row")).toHaveLength(1);
    expect(table.querySelector(".slot-open-row")).toBeNull();
    expect(heading(designer)).toBe("image designer 0/1");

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
    expect(started && started.call === "projectStart" ? started.members.map((one) => [one.name, one.role, one.tier]) : null).toEqual([
      ["chief", "chief", null],
      ["lead1", "lead", null],
      ["lead2", "lead", null],
      ["d1", "designer", null],
      ["w1", "worker", "standard"],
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

it("describes a converted member by its own effective role and tier", () => {
  expect(roleWords(member("w1-backup"))).toBe("standard worker");
  expect(roleWords(member("r2", { role: "reviewer", tier: "complex" }))).toBe("complex reviewer");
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
      "7 here, over the limit of 5. All members keep their places. Hiring resumes below the limit.",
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
