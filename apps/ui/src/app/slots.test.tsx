// @vitest-environment jsdom
// The team's slots in Project settings and New project: wide dialog, top Leadership cards,
// dashed empty Hire wells, raised holder cards with top-right Fire (disabled with refusal
// reason when busy or sole coordinator) + inline confirmation, locked Role/Tier on Hire,
// editable Tier on Edit, and zero Give-to or Suggest-a-team controls.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
import { NewProjectDialog, ProjectSettingsDialog } from "./ProjectDialogs";
import { NewTaskDialog } from "./Dialogs";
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
    const call = request.call;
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
            note: null,
            ownHands: call.call === "memberAdd" ? Boolean(call.own_hands) : false,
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
    if (call.call === "memberRemove") {
      return {
        kind: "board",
        reply: {
          reply: "memberRemoved",
          name: call.name,
          backup: null,
          ...(call.handover_to ? { handed_over_to: call.handover_to } : {}),
          handed_over_tasks: call.handover_to ? 2 : 0,
          handed_over_messages: call.handover_to ? 1 : 0,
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
  note: null,
  ownHands: false,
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
const cell = (page: HTMLElement, slot: string) => {
  const found = page.querySelector<HTMLTableCellElement>(`td[aria-label='the ${slot} slot']`);
  if (!found) throw new Error(`no slot ${slot}`);
  return found;
};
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

  it("shows Leadership at the top and every role row across the four tiers plus image designer", async () => {
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team)} onChanged={() => undefined} onClose={() => undefined} />);
    expect(page.querySelector("dialog.dialog-wide")).not.toBeNull();
    expect([...page.querySelectorAll("table.slots thead th")].map(words)).toEqual(["Role", "critical", "complex", "standard", "light"]);
    expect([...page.querySelectorAll("table.slots tbody th")].map(words)).toEqual([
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
    expect([...page.querySelectorAll(".leader-card")].map((one) => one.getAttribute("data-member"))).toEqual(["chief"]);
    // Zero Give-to controls anywhere in the slot grid.
    expect(page.querySelector(".slot-give")).toBeNull();
  });

  it("shows a raised holder card with top-right Fire, status, backup, and disables Fire with refusal reason when busy", async () => {
    const busyTasks = [task("T-4", "w1", "working")];
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team, busyTasks)} onChanged={() => undefined} onClose={() => undefined} />);
    const worker = cell(page, "standard worker");
    expect([...worker.querySelectorAll(".slot-holder .member-name")].map(words)).toEqual(["@w1", "@w2"]);
    expect(words(worker)).toContain("This slot is held by more than one team member: fire the others.");
    const w1 = worker.querySelector(".slot-holder");
    expect(words(w1)).toContain("Pi · openai/luna · low");
    expect(words(w1)).toContain("busy on T-4");
    expect(words(w1)).toContain("backup @w1-backup");
    // Fire on w1 is disabled with exact board refusal reason because it holds T-4.
    const fireW1 = button(w1!, "Fire w1");
    expect(fireW1.disabled).toBe(true);
    expect(fireW1.title).toBe("w1 holds T-4 still: a team member is taken off once what it holds is accepted");
    // w2 holds no task so Fire is enabled, and its status is paused by person.
    const w2 = worker.querySelectorAll(".slot-holder")[1]!;
    expect(words(w2)).toContain("paused by person");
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
    await press(page, "Fire the backup of w1");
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

  it("hires a Lead post-creation with own_hands passed atomically in memberAdd", async () => {
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team)} onChanged={() => undefined} onClose={() => undefined} />);
    await press(page, "Hire Lead");
    set(field(page, "Harness for the new team member"), "pi");
    const hands = field(page, "Do with its own hands: the new team member") as HTMLInputElement;
    act(() => hands.click());
    await press(page.querySelector("form.staff-add")!, "Hire");
    expect(calls.filter((call) => call.call === "memberAdd")).toMatchObject([{ role: "lead", own_hands: true }]);
    // Must not send a follow-up memberHands call for a freshly hired coordinator.
    expect(calls.filter((call) => call.call === "memberHands")).toEqual([]);
  });

  it("shows an active cooldown on a slot card and clears it with Try again now", async () => {
    const cooled = [
      member("w1", {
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

  it("fires a coordinator with explicit handover when another coordinator remains", async () => {
    const multi = [
      member("chief", { role: "chief", tier: null }),
      member("lead1", { role: "lead", tier: null }),
      member("lead2", { role: "lead", tier: null }),
    ];
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(multi)} onChanged={() => undefined} onClose={() => undefined} />);
    await press(page, "Fire lead1");
    const select = field(page, "Hand over work from lead1 to") as HTMLSelectElement;
    expect([...select.options].map((o) => o.value)).toEqual(["chief", "lead2"]);
    set(select, "lead2");
    await press(page, "Confirm firing lead1");
    expect(calls.filter((call) => call.call === "memberRemove")).toEqual([{ call: "memberRemove", name: "lead1", handover_to: "lead2" }]);
    const leadership = [...page.querySelectorAll("fieldset.project-section")][0]!;
    expect(words(leadership.querySelector("[role=status]"))).toContain("lead1 is fired");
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
    const slots = FIXTURE_BOARD.members.filter((one) => one.backupOf === null && takesTasks(one.role)).flatMap((one) => rolesOf(one).map((role) => `${role} ${role === "designer" ? "" : one.tier}`));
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

  it("give a new task by each role and tier held, and by name to no backup", async () => {
    const page = await drawn(<NewTaskDialog bridge={bridge} board={board(team)} onClose={() => undefined} onChanged={() => undefined} />);
    const group = (label: string) => [...page.querySelectorAll(`optgroup[label^='${label}'] option`)].map(words);
    expect(group("By role and tier")).toEqual(["a standard worker", "a complex reviewer"]);
    expect(group("By name").map((one) => one.split(" · ")[0])).toEqual(["@w1", "@r2"]);
    expect(page.querySelector("optgroup[label^='By role and tier']")?.getAttribute("label")).not.toContain("free");
  });
});
