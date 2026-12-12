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
    if (call.call === "memberToBackup") {
      return {
        kind: "board",
        reply: {
          reply: "memberSwitched",
          member: member(call.name, { role: "lead", tier: null }),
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

  it("shows Leadership at the top and every role row (Leads first, 4 tiers, image designer)", async () => {
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team)} onChanged={() => undefined} onClose={() => undefined} />);
    expect(page.querySelector("dialog.dialog-wide")).not.toBeNull();
    expect([...page.querySelectorAll("table.slots thead th")].map(words)).toEqual(["Role", "critical", "complex", "standard", "light"]);
    expect([...page.querySelectorAll("table.slots tbody tr[data-role]")].map((tr) => tr.getAttribute("data-role"))).toEqual([
      "lead",
      "worker",
      "frontend",
      "architect",
      "researcher",
      "advisor",
      "reviewer",
      "tester",
      "integrator",
      "designer",
    ]);
    expect(words(page.querySelector("table.slots tbody tr[data-role='lead'] th"))).toContain("Leads");
    expect(cell(page, "lead").colSpan).toBe(4);
    expect(cell(page, "image designer").colSpan).toBe(4);
    expect(words(cell(page, "image designer"))).toContain("@d1");
    expect([...page.querySelectorAll(".leader-card")].map((one) => one.getAttribute("data-member"))).toEqual(["chief"]);
    expect(page.querySelector(".slot-give")).toBeNull();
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

  it("hires tier-less Leads inside Team slots without Own hands and supports Switch to backup", async () => {
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team)} onChanged={() => undefined} onClose={() => undefined} />);
    await press(page, "Hire lead");
    set(field(page, "Harness for the new team member"), "pi");
    expect(page.querySelector("input[aria-label*='own hands' i]")).toBeNull();
    await press(page.querySelector("form.staff-add")!, "Hire");
    const addedLeads = calls.filter((call): call is Extract<BoardCall, { call: "memberAdd" }> => call.call === "memberAdd");
    expect(addedLeads).toMatchObject([{ role: "lead", tier: null }]);
    expect(addedLeads[0]?.own_hands).toBeFalsy();
    expect(calls.filter((call) => call.call === "memberHands")).toEqual([]);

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

  it("shows an active cooldown on a slot card and clears it with Try again now", async () => {
    const cooled = [
      member("w1", {
        cooldownReason: "its model is unavailable or has been moved",
        cooldownUntilMs: 9_999_999_999_999,
      }),
    ];
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(cooled)} onChanged={() => undefined} onClose={() => undefined} />);
    const card = cell(page, "standard worker").querySelector(".slot-card");
    expect(words(card)).toContain("Reported · its model is unavailable or has been moved");
    expect(words(card).match(/its model is unavailable/g)).toHaveLength(1);
    await press(page, "Try w1 again now");
    expect(calls.filter((call) => call.call === "memberStart")).toEqual([{ call: "memberStart", name: "w1" }]);
    expect(words(page.querySelector("[role=status]"))).toBe("@w1 cooldown cleared.");
  });

  it("uses the same report across harnesses and roles without adding recovery controls to leaders or backups", async () => {
    const report = (name: string, harness: string, over: Partial<MemberView> = {}) => member(name, {
      harness, model: `${harness}-model`, modelName: null, cooldownReason: "account out of credit: private reply",
      cooldownUntilMs: Date.now() + 240_000, ...over,
    });
    const team = [
      report("chief", "codex", { role: "chief", tier: null }),
      report("counsel", "muse", { role: "counsel", tier: null }),
      report("lead1", "devin", { role: "lead", tier: null }),
      report("w1", "pi", { running: true }),
      report("w1-backup", "agy", { backupOf: "w1" }),
      report("fe2", "claude", { role: "frontend" }),
    ];
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(team)} onChanged={() => undefined} onClose={() => undefined} />);
    const rows = [...page.querySelectorAll(".board-cooldowns li")];
    expect(rows).toHaveLength(team.length);
    for (const who of team) {
      const row = rows.find((el) => words(el).includes(`@${who.name} · ${who.model}`));
      expect(row?.querySelector("strong")?.textContent).toBe("Reported · account out of credit");
    }
    expect(page.querySelectorAll(".member-cooldown")).toHaveLength(team.length);
    expect(words(page.querySelector('[data-member="w1"]'))).toContain("running");
    expect(words(page.querySelector('[data-member="w1"]'))).toContain("backup @w1-backup");
    expect(words(page)).not.toMatch(/private reply|Provider reset|quota reached|limit reached/);
    expect([...page.querySelectorAll('button[aria-label^="Try "]')].map((el) => el.getAttribute("aria-label")).sort())
      .toEqual(["Try fe2 again now", "Try lead1 again now", "Try w1 again now"]);
  });

  it("counts down in open Settings, removes expired reports and drops a recovered member on refresh", async () => {
    const now = 1_800_000_000_000;
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"], now });
    const active = member("fe2", {
      role: "frontend", harness: "claude", model: "fable", modelName: "Fable",
      cooldownReason: "Fable limit reached · routing pause 60 min · provider reset about 3 h 5 min after refusal",
      cooldownUntilMs: now + 75_000,
    });
    const settings = (who: MemberView) => (
      <ProjectSettingsDialog bridge={bridge} board={board([who])} onChanged={() => undefined} onClose={() => undefined} />
    );
    const page = await drawn(settings(active));
    const dialog = page.querySelector("dialog");
    const card = page.querySelector('.slot-card[data-member="fe2"]')!;
    expect(words(card)).toContain("Reported · Fable limit reached · Board pause ends in ~1m");
    expect(words(page.querySelector(".board-cooldowns"))).toContain("Provider reset ~3h 5m after refusal");
    act(() => void vi.advanceTimersByTime(30_000));
    expect(words(card)).toContain("Board pause ends in <1m");
    expect(words(page.querySelector(".board-cooldowns"))).toContain("Provider reset ~3h 5m after refusal");
    act(() => void vi.advanceTimersByTime(45_000));
    expect(page.querySelector(".board-cooldowns, .member-cooldown, [aria-label^='Try ']")).toBeNull();
    expect(words(card)).toContain("ready");
    await act(async () => root?.render(settings({ ...active, cooldownUntilMs: now + 180_000 })));
    expect(words(card)).toContain("Fable limit reached");
    await act(async () => root?.render(settings(member("fe2", { role: "frontend" }))));
    expect(page.querySelector("dialog")).toBe(dialog);
    expect(page.querySelector(".board-cooldowns, .member-cooldown, [aria-label^='Try ']")).toBeNull();
    expect(words(page)).not.toMatch(/Fable limit|reset ~|Board pause/);
    expect(calls.some((call) => call.call === "memberStart")).toBe(false);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("fires a lead with optional handover to another standing lead (never Chief)", async () => {
    const multi = [
      member("chief", { role: "chief", tier: null }),
      member("lead1", { role: "lead", tier: null }),
      member("lead2", { role: "lead", tier: null }),
    ];
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board(multi)} onChanged={() => undefined} onClose={() => undefined} />);
    await press(page, "Fire lead1");
    const select = field(page, "Hand over work from lead1 to") as HTMLSelectElement;
    // Default "" returns features to queue / Chief; only other standing Leads appear as explicit targets.
    expect([...select.options].map((o) => o.value)).toEqual(["", "lead2"]);
    set(select, "lead2");
    await press(page, "Confirm firing lead1");
    expect(calls.filter((call) => call.call === "memberRemove")).toEqual([{ call: "memberRemove", name: "lead1", handover_to: "lead2" }]);
    const slotsFieldset = [...page.querySelectorAll("fieldset.project-section")][1]!;
    expect(words(slotsFieldset.querySelector("[role=status]"))).toContain("@lead1");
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
