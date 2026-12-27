// @vitest-environment jsdom
// Default team Phase 2 across Settings → Default team, New Project prefill, Project Settings
// per-slot & team-level Apply default + atomic membersAdd, and fixture preview support.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberSpec } from "../bindings/MemberSpec";
import type { MemberView } from "../bindings/MemberView";
import type { TeamSlot } from "../bindings/TeamSlot";
import type { Bridge } from "../host/bridge";
import { ask } from "../host/board";
import { fixtureLink } from "../host/fixture";
import type { HostIdentityInfo } from "../host/link";
import { AppSettingsDialog, NewProjectDialog, ProjectSettingsDialog } from "./ProjectDialogs";
import { expandInstanceNames } from "./projectForms";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const HOST: HostIdentityInfo = {
  hostId: "h1",
  bootId: "b1",
  os: "macos",
  arch: "aarch64",
  hostname: "mac",
  homeDir: "/Users/demo",
  pathSep: "/",
  capabilities: ["global-rules", "host-capabilities", "quota-thresholds"],
};

const spec = (over: Partial<MemberSpec> = {}): MemberSpec => ({
  name: "",
  role: "worker",
  harness: "pi",
  model: "openai/luna",
  effort: "low",
  read: null,
  args: [],
  tier: "standard",
  ...over,
});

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
  isConsensusCoordinator: false,
  inConsensus: false,
  switchingTo: null,
  atRest: false,
  note: null,
  availability: { state: "available" },
  terminals: [],
  tier: "standard",
  ...over,
});

const board = (members: MemberView[], defaultTeamDiffering: TeamSlot[] = []): BoardView => ({
  project: { slug: "pantry", name: "Pantry", dir: "/work/pantry", description: null, paused: false },
  members,
  tasks: [],
  unreadForYou: 0,
  change: 1,
  defaultTeamDiffering,
});

function createDefaultTeamHost(options?: {
  initialMembers?: MemberSpec[] | null;
  initialRevision?: string | null;
  updatedProjects?: string[];
  holdGet?: boolean;
  holdSet?: boolean;
}) {
  let savedMembers: MemberSpec[] | null = options?.initialMembers ?? null;
  let revision: string | null = options?.initialRevision ?? (savedMembers === null ? null : "r1");
  let nextSetError: string | null = null;
  let nextApplyError: string | null = null;
  let nextMembersAddError: string | null = null;
  let releaseGet: (() => void) | null = null;
  let releaseSet: (() => void) | null = null;
  const calls: BoardCall[] = [];
  let revSeq = revision ? Number(revision.replace(/\D/g, "")) || 1 : 0;

  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: async (req): Promise<HostResponse> => {
      if (req.op !== "board") return { kind: "ok" };
      calls.push(req.call);
      const call = req.call;
      if (call.call === "globalRulesGet") {
        return { kind: "board", reply: { reply: "globalRules", settings: { rules: { all: "", roles: [] }, blockMaxBytes: 2500 } } };
      }
      if (call.call === "harnesses") {
        return {
          kind: "board",
          reply: {
            reply: "harnesses",
            harnesses: [
              { id: "pi", displayName: "Pi", installed: true, supportsMcp: true, canGenerateImages: false, canGenerateVideos: false },
              { id: "codex", displayName: "Codex", installed: true, supportsMcp: true, canGenerateImages: true, canGenerateVideos: false },
              { id: "muse", displayName: "Muse Code", installed: true, supportsMcp: true, canGenerateImages: true, canGenerateVideos: true },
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
              models:
                call.harness === "codex"
                  ? [{ id: "gpt-5", label: "GPT-5", efforts: ["medium", "high"], defaultEffort: "high", markedDefault: true }]
                  : [
                      { id: "luna", provider: "openai", label: "Luna", efforts: ["low", "high"], defaultEffort: "low", markedDefault: true },
                      { id: "nova", label: "Nova", efforts: ["low", "high"], defaultEffort: "low" },
                    ],
              readAt: 1,
              freshness: { state: "fresh" },
              how: "mock",
            },
            read: `tok.${call.harness}`,
          },
        };
      }
      if (call.call === "defaultTeamGet") {
        if (options?.holdGet && !releaseGet) {
          await new Promise<void>((resolve) => {
            releaseGet = resolve;
          });
        }
        return {
          kind: "board",
          reply: {
            reply: "defaultTeam",
            members: savedMembers ? savedMembers.map((one) => ({ ...one, args: [...one.args] })) : null,
            revision,
          },
        };
      }
      if (call.call === "defaultTeamSet") {
        if (options?.holdSet) {
          await new Promise<void>((resolve) => {
            releaseSet = resolve;
          });
        }
        if (nextSetError !== null) {
          const message = nextSetError;
          nextSetError = null;
          return { kind: "error", code: "refused", message };
        }
        if (call.expected_revision !== revision) {
          return { kind: "error", code: "refused", message: "default team changed since you read it; reload and try again" };
        }
        const firstSave = savedMembers === null;
        savedMembers = call.members.map((one) => ({ ...one, name: "", args: [...one.args] }));
        revSeq += 1;
        revision = `r${revSeq}`;
        return {
          kind: "board",
          reply: {
            reply: "defaultTeamSaved",
            members: savedMembers.map((one) => ({ ...one, args: [...one.args] })),
            revision,
            updated_projects: firstSave ? [] : (options?.updatedProjects ?? ["pantry", "ledger"]),
          },
        };
      }
      if (call.call === "teamApplyDefault") {
        if (nextApplyError !== null) {
          const message = nextApplyError;
          nextApplyError = null;
          return { kind: "error", code: "refused", message };
        }
        return { kind: "board", reply: { reply: "members", members: [member("w1")] } };
      }
      if (call.call === "membersAdd") {
        if (nextMembersAddError !== null) {
          const message = nextMembersAddError;
          nextMembersAddError = null;
          return { kind: "error", code: "refused", message };
        }
        let n = 1;
        return {
          kind: "board",
          reply: {
            reply: "members",
            members: call.members.map((one) =>
              member(one.name || `w${n++}`, {
                role: one.role,
                tier: one.tier,
                harness: one.harness,
                model: one.model,
                effort: one.effort,
              }),
            ),
          },
        };
      }
      if (call.call === "projectStart") {
        return {
          kind: "board",
          reply: {
            reply: "projectStarted",
            project: { slug: "demo", name: "Demo", dir: call.dir, description: null, paused: false },
            chief_failed: null,
            not_started: [],
          },
        };
      }
      return { kind: "board", reply: { reply: "ok" } as never };
    },
  };

  return {
    bridge,
    calls,
    refuseNextSet: (message: string) => {
      nextSetError = message;
    },
    refuseNextApply: (message: string) => {
      nextApplyError = message;
    },
    refuseNextMembersAdd: (message: string) => {
      nextMembersAddError = message;
    },
    resolveGet: () => {
      releaseGet?.();
    },
    resolveSet: () => {
      releaseSet?.();
    },
    setHostState: (members: MemberSpec[] | null, rev: string | null) => {
      savedMembers = members;
      revision = rev;
    },
  };
}

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

const flush = async (turns = 6) => {
  for (let i = 0; i < turns; i += 1) {
    await act(async () => {
      await Promise.resolve();
    });
  }
};

const mount = async (node: React.ReactNode) => {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  await act(async () => root?.render(node));
  await flush();
  return page;
};

const words = (el: Element | null | undefined) => (el?.textContent ?? "").replace(/\s+/g, " ").trim();
const button = (within: ParentNode, label: string) => {
  const found =
    within.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`) ??
    [...within.querySelectorAll("button")].find((one) => one.textContent?.trim() === label);
  if (!found) throw new Error(`no button "${label}"`);
  return found;
};
const press = async (within: ParentNode, label: string) => {
  const el = button(within, label);
  await act(async () => el.click());
  await flush();
};
const field = (within: ParentNode, label: string) => {
  const found = within.querySelector<HTMLInputElement | HTMLSelectElement>(`[aria-label="${label}"], [name="${label}"]`);
  if (!found) throw new Error(`no field "${label}"`);
  return found;
};
const set = async (el: HTMLInputElement | HTMLSelectElement, value: string) => {
  const proto = el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  await act(async () => {
    Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(el, value);
    el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
  await flush();
};
const cell = (page: HTMLElement, slot: string) => {
  const found = page.querySelector<HTMLElement>(`[aria-label="the ${slot} slot"]`);
  if (!found) throw new Error(`no slot "${slot}"`);
  return found;
};

describe("Settings → Default team", () => {
  it("saves the chosen model, effort and count for a video designer slot on Muse Code", async () => {
    const host = createDefaultTeamHost();
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={HOST} initialSection="defaultTeam" onClose={() => undefined} />);
    const panel = page.querySelector<HTMLElement>("#settings-panel-defaultTeam")!;
    await press(panel, "Add complex video designer");
    const harness = field(panel, "Harness for video designer 1");
    expect([...harness.querySelectorAll("option")].map((one) => one.value)).toEqual(["", "muse"]);
    await set(harness, "muse");
    await set(field(panel, "Model for video designer 1"), "nova");
    await set(field(panel, "Effort for video designer 1"), "high");
    const counts = panel.querySelectorAll<HTMLButtonElement>('[aria-label="Instances for video designer 1"] .slot-count-btn');
    await act(async () => counts[1]!.click());
    expect(page.querySelector("#settings-tab-defaultTeam .settings-tab-flag")?.textContent).toBe("1 unsaved");
    await press(panel, "Save");
    const saved = spec({ role: "video", tier: "complex", harness: "muse", model: "nova", effort: "high", read: "tok.muse" });
    expect(host.calls.filter((call) => call.call === "defaultTeamSet")).toEqual([
      { call: "defaultTeamSet", expected_revision: null, members: [saved, saved] },
    ]);
    expect(page.querySelector("#settings-tab-defaultTeam .settings-tab-flag")).toBeNull();
  });

  it("lazy-loads on first visit, handles first save vs subsequent update, Discard, and atomic blocker refusal without skip-busy copy", async () => {
    const host = createDefaultTeamHost({ initialMembers: null, initialRevision: null });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={HOST} onClose={() => undefined} />);

    // Not mounted or fetched while on Global rules.
    expect(host.calls.some((c) => c.call === "defaultTeamGet")).toBe(false);
    await press(page, "Default team");
    expect(host.calls.filter((c) => c.call === "defaultTeamGet")).toHaveLength(1);

    const panel = page.querySelector<HTMLElement>("#settings-panel-defaultTeam")!;
    expect(panel.hidden).toBe(false);
    expect(words(panel)).toContain("Your first save sets this host's baseline and touches no existing projects");
    expect(words(panel)).not.toMatch(/skip(ped|s)?.*busy|busy.*skip/i);
    expect(button(panel, "Save").disabled).toBe(true);
    expect(button(panel, "Discard").disabled).toBe(true);

    // Add 2× standard worker on Pi (name input hidden in Default team).
    await press(panel, "Add standard worker");
    expect(panel.querySelector("input[aria-label^='Name']")).toBeNull();
    // Save waits until harness is chosen.
    expect(button(panel, "Save").disabled).toBe(true);
    expect(words(panel.querySelector(".settings-foot-status"))).toContain("Choose a harness for standard worker.");

    await set(field(panel, "Harness for worker 1"), "pi");
    const countBtns = panel.querySelectorAll<HTMLButtonElement>('[aria-label="Instances for worker 1"] .slot-count-btn');
    await act(async () => countBtns[1]!.click());
    await flush();

    // Tab flag + Discard/Save enabled.
    expect(page.querySelector("#settings-tab-defaultTeam .settings-tab-flag")?.textContent).toBe("1 unsaved");
    expect(button(panel, "Discard").disabled).toBe(false);
    expect(button(panel, "Save").disabled).toBe(false);

    // Discard restores clean empty baseline.
    await press(panel, "Discard");
    expect(page.querySelector("#settings-tab-defaultTeam .settings-tab-flag")).toBeNull();
    expect(panel.querySelectorAll(".slot-card")).toHaveLength(0);
    expect(button(panel, "Save").disabled).toBe(true);

    // Configure again and save first baseline (expected_revision: null).
    await press(panel, "Add standard worker");
    await set(field(panel, "Harness for worker 1"), "pi");
    // Default team cards show harness + model/effort instead of never-saved @w1 handles.
    expect(words(cell(panel, "standard worker").querySelector(".slot-card .member-name"))).toBe("Pi");
    expect(words(cell(panel, "standard worker").querySelector(".slot-card .member-meta"))).toBe("openai/luna · low");
    expect(panel.textContent).not.toContain("@w1");
    await press(panel, "Save");
    const firstSet = host.calls.find((c): c is Extract<BoardCall, { call: "defaultTeamSet" }> => c.call === "defaultTeamSet")!;
    expect(firstSet.expected_revision).toBeNull();
    expect(firstSet.members).toEqual([
      { name: "", role: "worker", tier: "standard", harness: "pi", model: "openai/luna", effort: "low", read: "tok.pi", args: [] },
    ]);
    expect(words(panel.querySelector(".rules-saved"))).toContain("Baseline set for Local; no existing projects were changed.");
    expect(words(panel)).toContain("Saving atomically updates matching slots across projects on this host");
    expect(words(panel)).not.toMatch(/skip(ped|s)?.*busy|busy.*skip/i);

    // Subsequent edit + atomic refusal listing all blockers preserves draft cleanly without doubled "Not saved:" prefix.
    await press(panel, "Add complex frontend designer");
    await set(field(panel, "Harness for frontend designer 1"), "codex");
    host.refuseNextSet("the Default Team is not saved:\n- pantry: @w1 is busy on T-4\n- ledger: @fe1 is blocked (unconfirmed)");
    await press(panel, "Save");
    const alert = panel.querySelector<HTMLElement>('.dialog-refusal[role="alert"]');
    expect(alert?.textContent).toBe("the Default Team is not saved:\n- pantry: @w1 is busy on T-4\n- ledger: @fe1 is blocked (unconfirmed)");
    expect(page.querySelector("#settings-tab-defaultTeam .settings-tab-flag")?.textContent).toBe("1 unsaved");

    // Retrying save succeeds with expected_revision "r1" and names updated projects.
    await press(panel, "Save");
    const sets = host.calls.filter((c): c is Extract<BoardCall, { call: "defaultTeamSet" }> => c.call === "defaultTeamSet");
    expect(sets.at(-1)?.expected_revision).toBe("r1");
    expect(words(panel.querySelector(".rules-saved"))).toContain("Updated matching slots in 2 projects:");
    expect([...panel.querySelectorAll(".rules-saved .rules-seat")].map(words)).toEqual(["pantry", "ledger"]);
    expect(page.querySelector("#settings-tab-defaultTeam .settings-tab-flag")).toBeNull();
  });

  it("guards closing Settings when Default team has unsaved edits or a save in flight", async () => {
    const host = createDefaultTeamHost({ initialMembers: [spec()], initialRevision: "r1", holdSet: true });
    const onClose = vi.fn();
    const page = await mount(
      <AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={HOST} initialSection="defaultTeam" onClose={onClose} />,
    );
    const panel = page.querySelector<HTMLElement>("#settings-panel-defaultTeam")!;

    await press(panel, "Add light tester");
    await set(field(panel, "Harness for tester 1"), "codex");
    expect(page.querySelector("#settings-tab-defaultTeam .settings-tab-flag")?.textContent).toBe("1 unsaved");

    // Closing asks before discarding unsaved Default team edits.
    await press(page, "Close");
    expect(onClose).not.toHaveBeenCalled();
    expect(words(page.querySelector(".settings-leave"))).toContain("Default team has 1 unsaved slot change.");

    // Keep editing dismisses the banner and keeps the user on Default team.
    await press(page, "Keep editing");
    expect(page.querySelector(".settings-leave")).toBeNull();
    expect(page.querySelector("#settings-tab-defaultTeam")?.getAttribute("aria-selected")).toBe("true");

    // Trigger save in flight: editor fieldset is locked (disabled) so edits cannot be lost mid-save, and Close waits.
    const saveBtn = button(panel, "Save");
    await act(async () => {
      saveBtn.click();
    });
    expect(panel.querySelector<HTMLFieldSetElement>("fieldset.default-team-fieldset")?.disabled).toBe(true);
    await press(page, "Close");
    expect(words(page.querySelector('.settings-leave[data-saving="true"]'))).toContain("Saving the default team");
    expect(onClose).not.toHaveBeenCalled();

    // When host finishes saving, Settings closes automatically.
    await act(async () => {
      host.resolveSet();
    });
    await flush();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("supports Cmd/Ctrl+S save shortcut, Reload saved team after stale revision refusal, and surfaces dropped saved efforts", async () => {
    const host = createDefaultTeamHost({
      initialMembers: [spec({ effort: "legacy" })],
      initialRevision: "r1",
    });
    const page = await mount(
      <AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={HOST} initialSection="defaultTeam" onClose={() => undefined} />,
    );
    const panel = page.querySelector<HTMLElement>("#settings-panel-defaultTeam")!;
    // Unlisted saved effort surfaces a quiet explanation instead of dropping silently.
    expect(words(panel)).toContain("Standard worker: openai/luna does not take the effort legacy now: low is picked.");

    // Simulate another window updating host revision to r2.
    host.setHostState([spec(), spec({ role: "reviewer", tier: "complex", harness: "codex", model: "gpt-5", effort: "high" })], "r2");

    await press(panel, "Add light tester");
    await set(field(panel, "Harness for tester 1"), "pi");

    // Press Ctrl+S on panel.
    await act(async () => {
      panel.querySelector(".settings-panel")?.dispatchEvent(new KeyboardEvent("keydown", { key: "s", ctrlKey: true, bubbles: true }));
    });
    await flush();
    expect(words(panel.querySelector('[role="alert"]'))).toContain("default team changed since you read it");

    // Clicking Reload saved team fetches the fresh r2 team.
    await press(panel, "Reload saved team");
    expect(words(cell(panel, "complex reviewer").querySelector(".slot-card .member-name"))).toBe("Codex");
    expect(page.querySelector("#settings-tab-defaultTeam .settings-tab-flag")).toBeNull();
  });
});

describe("Image designers in the Default team", () => {
  const harnesses = (panel: HTMLElement) => [...field(panel, "Harness for image designer 1").querySelectorAll("option")].map((one) => one.textContent);

  it("offers only harnesses that generate images, and every harness to the other roles", async () => {
    const host = createDefaultTeamHost();
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={HOST} initialSection="defaultTeam" onClose={() => undefined} />);
    const panel = page.querySelector<HTMLElement>("#settings-panel-defaultTeam")!;

    await press(panel, "Add standard worker");
    expect([...field(panel, "Harness for worker 1").querySelectorAll("option")].map((one) => one.textContent)).toEqual(["choose one", "Pi", "Codex", "Muse Code"]);
    await press(panel, "Remove");

    await press(panel, "Add light image designer");
    expect(harnesses(panel)).toEqual(["choose one", "Codex", "Muse Code"]);
    await set(field(panel, "Harness for image designer 1"), "codex");
    await set(field(panel, "Effort for image designer 1"), "medium");
    await press(panel, "Save");
    expect(host.calls.find((call) => call.call === "defaultTeamSet")).toMatchObject({
      members: [{ role: "designer", tier: "light", harness: "codex", model: "gpt-5", effort: "medium" }],
    });
  });

  it("shows a saved designer on a harness without image generation as it is, until another is picked", async () => {
    const host = createDefaultTeamHost({ initialMembers: [spec({ role: "designer" })] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={HOST} initialSection="defaultTeam" onClose={() => undefined} />);
    const panel = page.querySelector<HTMLElement>("#settings-panel-defaultTeam")!;

    await press(panel, "Edit standard image designer 1");
    expect(harnesses(panel)).toEqual(["Codex", "Muse Code", "Pi (cannot generate images here)"]);
    expect(words(panel)).toContain("An image designer needs a harness that generates images itself: choose Codex or Muse Code.");
    await set(field(panel, "Harness for image designer 1"), "codex");
    expect(harnesses(panel)).toEqual(["Codex", "Muse Code"]);
    expect(words(panel)).not.toContain("An image designer needs");
  });
});

describe("NewProjectDialog prefill from Default team", () => {
  it("prefills team slots with neutral handles, allows edits before starting, and submits valid read tokens", async () => {
    const host = createDefaultTeamHost({
      initialMembers: [
        spec({ role: "worker", tier: "standard", harness: "pi", model: "openai/luna", effort: "low" }),
        spec({ role: "worker", tier: "standard", harness: "pi", model: "openai/luna", effort: "low" }),
        spec({ role: "frontend", tier: "complex", harness: "codex", model: "gpt-5", effort: "high" }),
      ],
      initialRevision: "r1",
    });
    const onStarted = vi.fn();
    const page = await mount(
      <NewProjectDialog bridge={host.bridge} hostLabel="Local" onStarted={onStarted} onClose={() => undefined} />,
    );

    expect(words(page)).toContain("Prefilled from Local's default team — edit any slot below.");
    expect([...cell(page, "standard worker").querySelectorAll(".slot-holder .member-name")].map(words)).toEqual(["@w1", "@w2"]);
    expect([...cell(page, "complex frontend designer").querySelectorAll(".slot-holder .member-name")].map(words)).toEqual(["@fe1"]);

    // User can edit any prefilled slot before creating the project (remove one worker instance).
    await press(cell(page, "standard worker"), "Remove w2");
    expect([...cell(page, "standard worker").querySelectorAll(".slot-holder .member-name")].map(words)).toEqual(["@w1"]);

    await set(field(page, "directory"), "/work/demo");
    await set(field(page, "Harness for the Chief"), "pi");
    expect(button(page, "Start project").disabled).toBe(false);

    await press(page, "Start project");
    const started = host.calls.find((c): c is Extract<BoardCall, { call: "projectStart" }> => c.call === "projectStart");
    expect(started?.members.map((m) => [m.name, m.role, m.tier, m.harness, m.model, m.read])).toEqual([
      ["chief", "chief", null, "pi", "openai/luna", "tok.pi"],
      ["w1", "worker", "standard", "pi", "openai/luna", "tok.pi"],
      ["fe1", "frontend", "complex", "codex", "gpt-5", "tok.codex"],
    ]);
  });

  it("does not overwrite slots if the user already edited before defaultTeamGet resolves", async () => {
    const host = createDefaultTeamHost({
      initialMembers: [spec({ role: "reviewer", tier: "critical", harness: "codex", model: "gpt-5", effort: "high" })],
      initialRevision: "r1",
      holdGet: true,
    });
    const page = await mount(<NewProjectDialog bridge={host.bridge} hostLabel="Local" onStarted={() => undefined} onClose={() => undefined} />);

    // User hires a slot while defaultTeamGet is still in flight.
    await press(page, "Hire light tester");
    await set(field(page, "Harness for tester 1"), "pi");

    await act(async () => {
      host.resolveGet();
    });
    await flush();

    // User's slot stays intact; late default prefill is skipped.
    expect([...cell(page, "light tester").querySelectorAll(".slot-holder .member-name")].map(words)).toEqual(["@t1"]);
    expect(cell(page, "critical reviewer").querySelectorAll(".slot-holder")).toHaveLength(0);
    expect(words(page)).not.toContain("Prefilled from");
  });

  it("revalidates prefilled slots and surfaces dropped efforts even when defaultTeamGet resolves after model lists", async () => {
    const host = createDefaultTeamHost({
      initialMembers: [spec({ role: "worker", tier: "standard", harness: "pi", model: "openai/luna", effort: "legacy" })],
      initialRevision: "r1",
      holdGet: true,
    });
    const page = await mount(<NewProjectDialog bridge={host.bridge} hostLabel="Local" onStarted={() => undefined} onClose={() => undefined} />);

    // Models have already resolved while defaultTeamGet is still held; fill folder & Chief first.
    await set(field(page, "directory"), "/work/late");
    await set(field(page, "Harness for the Chief"), "pi");
    expect(host.calls.some((c) => c.call === "models")).toBe(true);

    // Now defaultTeamGet resolves late: prefilled slot revalidates immediately and Start project stays enabled.
    await act(async () => {
      host.resolveGet();
    });
    await flush();
    expect(words(page)).toContain("Standard worker: openai/luna does not take the effort legacy now: low is picked.");
    expect(button(page, "Start project").disabled).toBe(false);
  });

  it("keeps draft handles strictly unique across tiers and targets the exact slot when critical grows past complex", async () => {
    expect(expandInstanceNames("w2", 1, ["w1", "w2"])).toEqual(["w3"]);

    const host = createDefaultTeamHost({ initialMembers: null, initialRevision: null });
    const page = await mount(<NewProjectDialog bridge={host.bridge} hostLabel="Local" onStarted={() => undefined} onClose={() => undefined} />);

    await press(page, "Hire critical worker");
    await set(field(page, "Harness for worker 1"), "pi");
    await press(page, "Hire complex worker");
    await set(field(page, "Harness for worker 2"), "codex");

    // Grow critical worker to 2×: handles advance uniquely (@w1, @w2 in critical; @w3 in complex).
    await press(cell(page, "critical worker"), "Edit w1");
    const counts = page.querySelectorAll<HTMLButtonElement>('[aria-label="Instances for worker 1"] .slot-count-btn');
    await act(async () => counts[1]!.click());
    await flush();

    expect([...cell(page, "critical worker").querySelectorAll(".slot-holder .member-name")].map(words)).toEqual(["@w1", "@w2"]);
    expect([...cell(page, "complex worker").querySelectorAll(".slot-holder .member-name")].map(words)).toEqual(["@w3"]);

    // Edit on complex worker targets complex worker (Codex), and Remove removes only complex worker.
    await press(cell(page, "complex worker"), "Edit w3");
    expect(words(page.querySelector(".slot-open-row .slot-badge"))).toBe("Slot: complex worker");
    await press(cell(page, "complex worker"), "Remove w3");
    expect(cell(page, "complex worker").querySelectorAll(".slot-holder")).toHaveLength(0);
    expect([...cell(page, "critical worker").querySelectorAll(".slot-holder .member-name")].map(words)).toEqual(["@w1", "@w2"]);
  });

  it("starts with empty slots and zero nagging banner when no default team is saved", async () => {
    const host = createDefaultTeamHost({ initialMembers: null, initialRevision: null });
    const page = await mount(<NewProjectDialog bridge={host.bridge} hostLabel="Local" onStarted={() => undefined} onClose={() => undefined} />);
    expect(page.querySelectorAll(".slot-holder")).toHaveLength(0);
    expect(words(page)).not.toContain("Prefilled");
    expect(page.querySelector('[role="alert"]')).toBeNull();
  });
});

describe("ProjectSettingsDialog Apply default & atomic membersAdd", () => {
  it("shows Apply default only on host-reported differing slots, applies per-slot, and uses 1-click vs inline confirm at team level", async () => {
    const host = createDefaultTeamHost({
      initialMembers: [
        spec({ role: "worker", tier: "standard", harness: "pi", model: "openai/luna", effort: "low" }),
        spec({ role: "frontend", tier: "complex", harness: "codex", model: "gpt-5", effort: "high" }),
      ],
      initialRevision: "r1",
    });
    const onChanged = vi.fn();

    // Case 1: Only an empty slot differs -> 1-click Apply default to team (no confirm bar).
    const emptyDiffBoard = board(
      [member("chief", { role: "chief", tier: null }), member("w1", { role: "worker", tier: "standard" })],
      [{ role: "frontend", tier: "complex" }],
    );
    const page1 = await mount(
      <ProjectSettingsDialog bridge={host.bridge} board={emptyDiffBoard} onChanged={onChanged} onClose={() => undefined} />,
    );
    expect(page1.querySelectorAll(".slot-apply-default")).toHaveLength(1);
    expect(button(cell(page1, "complex frontend designer"), "Apply default to complex frontend designer").title).toContain(
      "Apply default: Codex · gpt-5 · high",
    );
    expect(cell(page1, "standard worker").querySelector(".slot-apply-default")).toBeNull();
    expect(words(page1)).toContain("1 slot differs from this host's default team.");
    expect(button(page1, "Apply default to team").disabled).toBe(false);

    // Click per-slot Apply default on empty differing cell.
    await press(cell(page1, "complex frontend designer"), "Apply default to complex frontend designer");
    expect(host.calls.filter((c) => c.call === "teamApplyDefault")).toEqual([
      { call: "teamApplyDefault", slots: [{ role: "frontend", tier: "complex" }] },
    ]);
    expect(onChanged).toHaveBeenCalledTimes(1);

    // Click team-level Apply default to team (additive only -> immediate, no confirm).
    await press(page1, "Apply default to team");
    expect(page1.querySelector(".team-apply-confirm")).toBeNull();
    expect(host.calls.filter((c) => c.call === "teamApplyDefault").at(-1)).toEqual({
      call: "teamApplyDefault",
      slots: null,
    });

    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    // Case 2: Occupied slot differs -> per-slot AND team-level inline amber confirm with Escape cancel, plus refusal & closing openLeader.
    const occupiedDiffBoard = board(
      [
        member("chief", { role: "chief", tier: null }),
        member("w1", { role: "worker", tier: "standard", harness: "codex", model: "gpt-5" }),
        member("t1", { role: "tester", tier: "light", harness: "pi", model: "openai/luna" }),
      ],
      [
        { role: "worker", tier: "standard" },
        { role: "tester", tier: "light" },
        { role: "frontend", tier: "complex" },
      ],
    );
    const page2 = await mount(
      <ProjectSettingsDialog bridge={host.bridge} board={occupiedDiffBoard} onChanged={onChanged} onClose={() => undefined} />,
    );
    expect(cell(page2, "standard worker").querySelector(".slot-default-footer .slot-apply-default")).not.toBeNull();
    expect(cell(page2, "complex frontend designer").querySelector(".slot-empty .slot-apply-default")).not.toBeNull();

    // Per-slot Apply default on an occupied slot asks inline first (and Escape cancels & restores focus).
    const applyCallsBefore = host.calls.filter((c) => c.call === "teamApplyDefault").length;
    const workerApplyBtn = button(cell(page2, "standard worker"), "Apply default to standard worker");
    await press(cell(page2, "standard worker"), "Apply default to standard worker");
    const slotConfirm = cell(page2, "standard worker").querySelector<HTMLElement>(".slot-apply-confirm");
    expect(slotConfirm?.getAttribute("role")).toBe("alert");
    expect(words(slotConfirm)).toContain("Replace standard worker (1 member) with default (Pi · openai/luna · low)?");
    expect(host.calls.filter((c) => c.call === "teamApplyDefault")).toHaveLength(applyCallsBefore);

    await act(async () => {
      slotConfirm?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    await flush();
    expect(cell(page2, "standard worker").querySelector(".slot-apply-confirm")).toBeNull();
    expect(document.activeElement).toBe(workerApplyBtn);

    // Occupied slot whose default is empty clearly warns it will clear the slot.
    await press(cell(page2, "light tester"), "Apply default to light tester");
    const clearConfirm = cell(page2, "light tester").querySelector<HTMLElement>(".slot-apply-confirm");
    expect(words(clearConfirm)).toContain("Clear light tester (removes 1 member) to match default?");
    await press(clearConfirm!, "Apply default");
    expect(host.calls.filter((c) => c.call === "teamApplyDefault").at(-1)).toEqual({
      call: "teamApplyDefault",
      slots: [{ role: "tester", tier: "light" }],
    });

    // Open Chief editor in Leadership, then trigger team-level Apply default refusal: Leadership form closes and refusal displays in Team slots.
    await press(page2, "Edit chief");
    expect(page2.querySelector("form.staff-add")).not.toBeNull();

    const applyTeamBtn = button(page2, "Apply default to team");
    await press(page2, "Apply default to team");
    const confirm = page2.querySelector<HTMLElement>(".team-apply-confirm");
    expect(confirm?.getAttribute("role")).toBe("alert");
    expect(words(confirm)).toContain("Update 3 slots to match this host's default team?");
    expect(words(confirm)).not.toMatch(/skip(ped|s)?.*busy|busy.*skip/i);

    // Escape closes inline confirm without calling host and returns focus to button.
    await act(async () => {
      confirm?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    await flush();
    expect(page2.querySelector(".team-apply-confirm")).toBeNull();
    expect(document.activeElement).toBe(applyTeamBtn);

    // Confirm apply and verify openLeader closed + multi-line refusal renders cleanly in Team slots.
    host.refuseNextApply("cannot apply default team:\n- @w1 is busy on T-9\n- @fe1 is blocked");
    await press(page2, "Apply default to team");
    await press(page2.querySelector(".team-apply-confirm")!, "Apply default");
    expect(page2.querySelector("form.staff-add")).toBeNull();
    const teamFieldset = [...page2.querySelectorAll("fieldset.project-section")].find(
      (el) => el.querySelector("legend")?.textContent === "Team slots",
    )!;
    const refusalAlert = teamFieldset.querySelector<HTMLElement>(':scope > .dialog-refusal[role="alert"]');
    expect(refusalAlert?.textContent).toContain("@w1 is busy on T-9");
    expect(refusalAlert?.textContent).toContain("@fe1 is blocked");

    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    // Case 3: Matching team disables Apply default to team and shows matching state.
    const matchingBoard = board([member("chief", { role: "chief", tier: null }), member("w1")], []);
    const page3 = await mount(
      <ProjectSettingsDialog bridge={host.bridge} board={matchingBoard} onChanged={onChanged} onClose={() => undefined} />,
    );
    expect(page3.querySelectorAll(".slot-apply-default")).toHaveLength(0);
    expect(button(page3, "Apply default to team").disabled).toBe(true);
    expect(words(page3)).toContain("Matches this host's default team.");
  });

  it("sends custom names on atomic membersAdd when edited and shows refusal on atomic failure", async () => {
    const host = createDefaultTeamHost({ initialMembers: null, initialRevision: null });
    const page = await mount(
      <ProjectSettingsDialog
        bridge={host.bridge}
        board={board([member("chief", { role: "chief", tier: null })])}
        onChanged={() => undefined}
        onClose={() => undefined}
      />,
    );

    await press(page, "Hire standard worker");
    await set(field(page, "Name of the team member"), "api1");
    await set(field(page, "Harness for the new team member"), "pi");
    const counts = page.querySelectorAll<HTMLButtonElement>('[aria-label="Instances to hire"] .slot-count-btn');
    await act(async () => counts[1]!.click());
    await flush();

    host.refuseNextMembersAdd("slot would exceed 5 members");
    await press(page.querySelector("form.staff-add")!, "Hire 2×");
    expect(words(page.querySelector('form.staff-add [role="alert"]'))).toBe("slot would exceed 5 members");

    await press(page.querySelector("form.staff-add")!, "Hire 2×");
    const batch = host.calls.filter((c): c is Extract<BoardCall, { call: "membersAdd" }> => c.call === "membersAdd");
    expect(batch.at(-1)?.members.map((m) => m.name)).toEqual(["api1", "api2"]);
    expect(words(page)).toContain("Hired 2 instances: @api1, @api2.");
  });
});

describe("fixtureLink preview support for Default team & atomic membersAdd", () => {
  it("detects a differing video slot and applies its default without changing other slots", async () => {
    const link = fixtureLink();
    const projectBoard = async () => {
      const result = await ask(link, "pantry", { call: "show" });
      if (!result.ok || result.reply.reply !== "board") throw new Error("Missing fixture board");
      return result.reply.board;
    };
    const slot = { role: "video", tier: "complex" } as const;
    const config = { ...slot, harness: "muse", model: "default", effort: "high" };
    await ask(link, null, { call: "defaultTeamSet", expected_revision: null, members: [spec(config), spec(config)] });
    const before = await projectBoard();
    expect(before.defaultTeamDiffering).toContainEqual(slot);
    const page = await mount(<ProjectSettingsDialog bridge={link} board={before} onChanged={() => undefined} onClose={() => undefined} />);
    const target = cell(page, "complex video designer");
    expect(button(target, "Apply default to complex video designer").title).toContain("2× Muse Code · default · high");
    expect(cell(page, "standard video designer").querySelector(".slot-apply-default")).toBeNull();
    await press(target, "Apply default to complex video designer");
    const after = await projectBoard();
    expect(after.defaultTeamDiffering).toEqual(before.defaultTeamDiffering.filter((one) => one.role !== "video"));
    expect(after.members.filter((one) => one.role === "video")).toMatchObject([{ ...config, name: "v1" }, { ...config, name: "v2" }]);
  });

  it("handles defaultTeamGet, defaultTeamSet, teamApplyDefault, and membersAdd coherently", async () => {
    const link = fixtureLink();
    const initial = await ask(link, null, { call: "defaultTeamGet" });
    expect(initial).toEqual({ ok: true, reply: { reply: "defaultTeam", members: null, revision: null } });

    const saved = await ask(link, null, {
      call: "defaultTeamSet",
      expected_revision: null,
      members: [spec({ role: "frontend", tier: "complex", harness: "claude", model: "opus", effort: null })],
    });
    expect(saved).toMatchObject({
      ok: true,
      reply: { reply: "defaultTeamSaved", revision: "r1", updated_projects: [] },
    });

    const showAfter = await ask(link, "pantry", { call: "show" });
    expect(showAfter.ok && showAfter.reply.reply === "board" && showAfter.reply.board.defaultTeamDiffering.length).toBeGreaterThan(0);

    const applied = await ask(link, "pantry", { call: "teamApplyDefault", slots: null });
    expect(applied.ok).toBe(true);

    const showMatched = await ask(link, "pantry", { call: "show" });
    expect(showMatched.ok && showMatched.reply.reply === "board" ? showMatched.reply.board.defaultTeamDiffering : null).toEqual([]);

    const batch = await ask(link, "pantry", {
      call: "membersAdd",
      members: [
        spec({ name: "", role: "tester", tier: "light" }),
        spec({ name: "", role: "tester", tier: "light" }),
      ],
    });
    expect(batch.ok && batch.reply.reply === "members" ? batch.reply.members.map((m) => m.name) : null).toEqual(["t1", "t2"]);
  });
});
