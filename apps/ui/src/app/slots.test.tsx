// @vitest-environment jsdom
// The team's slots, a role and tier each, as Project settings and New project show them: a
// row for each role, the team's order; a column for each tier; the image designer's one
// slot. A held slot is a card; an empty one is added to where it is, its role and tier set.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { Bridge } from "../host/bridge";
import { NewTaskDialog } from "./Dialogs";
import { NewProjectDialog, ProjectSettingsDialog } from "./ProjectDialogs";
import { roleWords, rolesOf, takesTasks } from "./projectForms";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const calls: BoardCall[] = [];
const bridge: Bridge = {
  onEvent: () => () => undefined,
  request: async (request): Promise<HostResponse> => {
    if (request.op !== "board") {
      return { kind: "ok" };
    }
    calls.push(request.call);
    if (request.call.call === "harnesses") {
      return { kind: "board", reply: { reply: "harnesses", harnesses: [{ id: "pi", displayName: "Pi", installed: true, canGenerateImages: false, supportsMcp: true }] } };
    }
    if (request.call.call === "models") {
      const listing = { models: [{ id: "luna", provider: "openai", label: "Luna", efforts: ["low", "high"], defaultEffort: "low", markedDefault: true }], readAt: 1, freshness: { state: "fresh" as const }, how: "" };
      return { kind: "board", reply: { reply: "models", harness: "pi", listing, read: "r.1" } };
    }
    return { kind: "board", reply: { reply: "ok" } as never };
  },
};

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  calls.length = 0;
  document.body.replaceChildren();
});

const drawn = async (node: React.ReactNode) => {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  await act(async () => root?.render(node));
  await act(async () => undefined);
  return page;
};
const button = (page: HTMLElement, label: string) => {
  const found = page.querySelector<HTMLButtonElement>(`button[aria-label='${label}']`) ?? [...page.querySelectorAll("button")].find((one) => one.textContent === label);
  if (!found) throw new Error(`no button ${label}`);
  return found;
};
const press = async (page: HTMLElement, label: string) => {
  await act(async () => button(page, label).click());
  await act(async () => undefined);
};
const field = (page: HTMLElement, label: string) => {
  const found = page.querySelector<HTMLInputElement | HTMLSelectElement>(`[aria-label='${label}']`);
  if (!found) throw new Error(`no ${label}`);
  return found;
};
const set = (el: HTMLInputElement | HTMLSelectElement, value: string) => {
  const proto = el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  act(() => {
    Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(el, value);
    el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
};
const cell = (page: HTMLElement, slot: string) => {
  const found = page.querySelector<HTMLTableCellElement>(`td[aria-label='the ${slot} slot']`);
  if (!found) throw new Error(`no ${slot} slot`);
  return found;
};
const words = (el: Element | null) => (el?.textContent ?? "").replace(/\s+/g, " ").trim();

const member = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "worker",
  harness: "pi",
  model: "openai/luna",
  effort: "low",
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
  tier: "standard",
  roles: [over.role ?? "worker"],
  backupOf: null,
  terminals: [],
  ...over,
});
const board = (members: MemberView[]): BoardView => ({ project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members, tasks: [], unreadForYou: 0, change: 0 });

describe("Project settings: the team's slots", () => {
  const team = [
    member("chief", { role: "chief", tier: null, roles: ["chief"] }),
    member("w1", { roles: ["worker", "reviewer"], running: true }),
    member("w1-backup", { backupOf: "w1", roles: [], harness: "pi" }),
    member("w2", { stopped: true }),
    member("r2", { role: "reviewer", roles: ["reviewer"], tier: "complex" }),
    member("d1", { role: "designer", roles: ["designer"], tier: null, harness: "codex", model: null, effort: null }),
  ];

  it("shows a row for each role in the team's order, a column for each tier, and the image designer's one slot", async () => {
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team)} onChanged={() => undefined} onClose={() => undefined} />);
    expect([...page.querySelectorAll(".slots thead th")].map(words)).toEqual(["Role", "critical", "complex", "standard", "light"]);
    expect([...page.querySelectorAll(".slots tbody th")].map(words)).toEqual([
      "worker",
      "frontend designer",
      "architect",
      "researcher",
      "advisor",
      "reviewer",
      "tester",
      "integrator",
      "image designer",
    ]);
    expect(cell(page, "image designer").colSpan).toBe(4);
    expect(words(cell(page, "image designer"))).toContain("@d1");
    // The Chief and the leads are listed apart; members that take tasks are in their slots.
    expect([...page.querySelectorAll(".staff tbody tr")].map(words)).toEqual(["Chief of Staff chiefPi · openai/luna · lowChange"]);
  });

  it("shows a held slot as a card: who, what it runs on, its state, its Remove, and its backup; a member's own part once", async () => {
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team)} onChanged={() => undefined} onClose={() => undefined} />);
    const worker = cell(page, "standard worker");
    // Two members of one slot, from a board of before: each shown, and said.
    expect([...worker.querySelectorAll(".slot-card .member-name")].map(words)).toEqual(["@w1", "@w2"]);
    expect(words(worker)).toContain("This slot is held by more than one team member: remove the others.");
    const w1 = worker.querySelector(".slot-card");
    expect(words(w1)).toContain("Pi · openai/luna · low");
    expect(words(w1)).toContain("running");
    expect(words(w1)).toContain("backup @w1-backup");
    expect(words(worker.querySelectorAll(".slot-card")[1] ?? null)).toContain("stopped");
    // Its own part, with its backup's, once: where it holds its first role.
    expect([...w1!.querySelectorAll("button")].map((one) => one.getAttribute("aria-label"))).toEqual([
      "Remove worker from w1",
      "Edit w1",
      "Change the backup of w1",
      "Remove the backup of w1",
    ]);
    const review = cell(page, "standard reviewer");
    expect([...review.querySelectorAll("button")].map((one) => one.getAttribute("aria-label"))).toEqual(["Remove reviewer from w1"]);
    // A member with no backup is offered one; an empty slot is offered its Add.
    expect(button(cell(page, "complex reviewer"), "Add a backup for r2")).toBeTruthy();
    expect(button(cell(page, "light tester"), "Add a light tester")).toBeTruthy();
    expect(page.querySelector("td[aria-label='the standard worker slot'] button[aria-label^='Add a standard']")).toBeNull();
  });

  it("opens the member form in the slot's row with its role and tier set, and sends each act as its own", async () => {
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team)} onChanged={() => undefined} onClose={() => undefined} />);
    await press(page, "Add a light tester");
    const form = page.querySelector("tr[data-role='tester'] + tr.slot-form form");
    expect(form).not.toBeNull();
    expect((field(page, "Role of the new team member") as HTMLSelectElement).value).toBe("tester");
    expect((field(page, "Tier of the new team member") as HTMLSelectElement).value).toBe("light");
    set(field(page, "Harness for the new team member"), "pi");
    await press(page, "Add");
    expect(calls.filter((call) => call.call === "memberAdd")).toMatchObject([{ role: "tester", tier: "light", harness: "pi", model: "openai/luna" }]);

    await press(page, "Remove reviewer from w1");
    await press(page, "Remove reviewer from r2");
    await press(page, "Remove the backup of w1");
    expect(calls.filter((call) => call.call === "memberRole" || call.call === "memberRemove")).toEqual([
      { call: "memberRole", name: "w1", role: "reviewer", add: false },
      { call: "memberRemove", name: "r2" },
      { call: "memberRemove", name: "w1-backup" },
    ]);

    await press(page, "Add a backup for r2");
    expect(page.querySelector("tr[data-role='reviewer'] + tr.slot-form form")).not.toBeNull();
    set(field(page, "Harness for the backup of r2"), "pi");
    await press(page, "Add");
    expect(calls.filter((call) => call.call === "memberBackup")).toMatchObject([{ of: "r2", name: "r2-backup", harness: "pi", model: "openai/luna" }]);

    await press(page, "Edit w1");
    expect(page.querySelector("tr[data-role='worker'] + tr.slot-form form")).not.toBeNull();
    await press(page, "Save");
    expect(calls.filter((call) => call.call === "memberChange")).toMatchObject([{ name: "w1" }]);
  });

  it("shows an active cooldown on a slot card and clears it with Try again now", async () => {
    const cooled = [
      member("w1", {
        roles: ["worker"],
        cooldownReason: "its model is unavailable or has been moved",
        cooldownUntilMs: 9_999_999_999_999,
      }),
    ];
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(cooled)} onChanged={() => undefined} onClose={() => undefined} />);
    const card = cell(page, "standard worker").querySelector(".slot-card");
    expect(words(card)).toContain("on cooldown: its model is unavailable or has been moved");
    await press(page, "Try w1 again now");
    expect(calls.filter((call) => call.call === "memberStart")).toEqual([{ call: "memberStart", name: "w1" }]);
    expect(words(page.querySelector("[role=status]"))).toBe("w1 is ready to take tasks again.");
  });

  it("removes a coordinator with explicit handover when another coordinator remains", async () => {
    const multi = [
      member("chief", { role: "chief", tier: null, roles: ["chief"] }),
      member("lead1", { role: "lead", tier: null, roles: ["lead"] }),
      member("lead2", { role: "lead", tier: null, roles: ["lead"] }),
    ];
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(multi)} onChanged={() => undefined} onClose={() => undefined} />);
    await press(page, "Remove lead1");
    const select = field(page, "Hand over work from lead1 to") as HTMLSelectElement;
    expect([...select.options].map((o) => o.value)).toEqual(["chief", "lead2"]);
    set(select, "lead2");
    await press(page, "Confirm removing lead1");
    expect(calls.filter((call) => call.call === "memberRemove")).toEqual([{ call: "memberRemove", name: "lead1", handover_to: "lead2" }]);
  });
});

describe("Project settings: an empty slot given to a member of its tier", () => {
  const team = [
    member("w1", { roles: ["worker", "reviewer"], running: true }),
    member("w1-backup", { backupOf: "w1", roles: [] }),
    member("w2", { stopped: true, tier: "light" }),
    member("r2", { role: "reviewer", roles: ["reviewer"], tier: "complex" }),
    member("d1", { role: "designer", roles: ["designer"], tier: null, harness: "codex", model: null, effort: null }),
  ];

  it("offers each member of the slot's tier, no backup and no image designer, and gives it as a second role", async () => {
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team)} onChanged={() => undefined} onClose={() => undefined} />);
    // Each card says whose it is.
    expect([...page.querySelectorAll(".slot-card")].map((card) => card.getAttribute("data-member"))).toEqual(["w1", "w2", "r2", "w1", "d1"]);
    const offered = (slot: string) => [...cell(page, slot).querySelectorAll(`select[aria-label='Give the ${slot} slot to'] option`)].map(words);
    expect(offered("standard tester")).toEqual(["or give it to…", "@w1"]);
    expect(offered("complex tester")).toEqual(["or give it to…", "@r2"]);
    expect(offered("critical tester")).toEqual([]);
    expect(button(cell(page, "standard tester"), "Give the standard tester slot").disabled).toBe(true);
    set(field(page, "Give the standard tester slot to"), "w1");
    await press(page, "Give the standard tester slot");
    expect(calls.filter((call) => call.call === "memberRole")).toEqual([{ call: "memberRole", name: "w1", role: "tester", add: true }]);
    // Said by its slot: "a integrator" is not how anyone says it.
    expect(words(page.querySelector("[role=status]"))).toBe("w1 holds the standard tester slot too now.");
  });
});

describe("the dev window's made-up board", () => {
  it("holds each slot once", async () => {
    const { FIXTURE_BOARD } = await import("../host/fixture");
    const slots = FIXTURE_BOARD.members.filter((one) => one.backupOf === null && takesTasks(one.role)).flatMap((one) => rolesOf(one).map((role) => `${role} ${role === "designer" ? "" : one.tier}`));
    expect(slots.length).toBeGreaterThan(1);
    expect(new Set(slots).size).toBe(slots.length);
  });
});

describe("New project: the team's slots", () => {
  it("adds a member to a slot with its role and tier set, and a backup after it", async () => {
    const page = await drawn(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />);
    set(page.querySelector<HTMLInputElement>("input[name='directory']")!, "/work/p");
    set(field(page, "Harness for the Chief"), "pi");
    await press(page, "Add a complex reviewer");
    expect(page.querySelector("tr[data-role='reviewer'] + tr.slot-form fieldset")).not.toBeNull();
    expect((field(page, "Role of worker 1") as HTMLSelectElement).value).toBe("reviewer");
    expect((field(page, "Tier of worker 1") as HTMLSelectElement).value).toBe("complex");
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
});

describe("a backup and a member's other roles, beyond the team's slots", () => {
  const team = [
    member("w1", { roles: ["worker", "tester"] }),
    member("w1-backup", { backupOf: "w1", roles: [] }),
    member("r2", { role: "reviewer", roles: ["reviewer"], tier: "complex" }),
  ];

  it("say a backup is one, and every role a member holds", () => {
    expect(roleWords(team[0]!)).toBe("standard worker and tester");
    expect(roleWords(team[1]!)).toBe("backup of w1 (standard worker)");
    expect(roleWords(team[2]!)).toBe("complex reviewer");
  });

  it("give a new task by each role and tier held, and by name to no backup", async () => {
    const page = await drawn(<NewTaskDialog bridge={bridge} board={board(team)} onClose={() => undefined} onChanged={() => undefined} />);
    const group = (label: string) => [...page.querySelectorAll(`optgroup[label^='${label}'] option`)].map(words);
    expect(group("By role and tier")).toEqual(["a standard worker", "a complex reviewer", "a standard tester"]);
    expect(group("By name").map((one) => one.split(" · ")[0])).toEqual(["@w1", "@r2"]);
    expect(page.querySelector("optgroup[label^='By role and tier']")?.getAttribute("label")).not.toContain("free");
  });
});
