// @vitest-environment jsdom
// Setting up Consensus: the Coordinator's global rules, Settings → Default Counsel & Consensus,
// the New project form it fills in, and a project's own Coordinator and Counsels.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { DefaultCounsel } from "../bindings/DefaultCounsel";
import type { GlobalRules } from "../bindings/GlobalRules";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberSpec } from "../bindings/MemberSpec";
import type { MemberView } from "../bindings/MemberView";
import type { Bridge } from "../host/bridge";
import type { HostIdentityInfo } from "../host/link";
import { CONSENSUS_PRIVACY } from "./consensus";
import { countDirtyCounsels, defaultFromDrafts, draftsFromDefault, NO_COUNSELS, nextCoordinatorName } from "./defaultCounsel";
import { AppSettingsDialog, NewProjectDialog, ProjectSettingsDialog, type SettingsSection } from "./ProjectDialogs";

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
  capabilities: ["global-rules", "host-capabilities", "quota-thresholds", "continue-session-id"],
};

const LUNA = { harness: "pi", model: "openai/luna", effort: "high", modelName: "openai/luna", args: [] };
const SAVED: DefaultCounsel = {
  coordinator: { ...LUNA, args: ["--calm"] },
  counsels: [
    { name: "ada", ...LUNA, inConsensus: true },
    { name: "bob", ...LUNA, effort: "low", inConsensus: false },
  ],
};
const WORKER: MemberSpec = { name: "", role: "worker", harness: "pi", model: "openai/luna", effort: "low", read: null, args: [], tier: "standard" };

const member = (name: string, over: Partial<MemberView> = {}): MemberView => ({
  name,
  role: "counsel",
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
  tier: null,
  ...over,
});

const board = (...members: MemberView[]): BoardView => ({
  project: { slug: "pantry", name: "Pantry", dir: "/work/pantry", description: null, paused: false },
  members: [member("chief", { role: "chief" }), ...members],
  tasks: [],
  unreadForYou: 0,
  change: 1,
  defaultTeamDiffering: [],
});

function makeHost(start: { counsel?: DefaultCounsel | null; team?: MemberSpec[] | null; rules?: GlobalRules } = {}) {
  let counsel = start.counsel ?? null;
  let rules: GlobalRules = start.rules ?? { all: "", roles: [] };
  let refusal: string | null = null;
  let held: string | null = null;
  const calls: BoardCall[] = [];
  const reply = (call: BoardCall): Extract<HostResponse, { kind: "board" }>["reply"] | null => {
    switch (call.call) {
      case "harnesses":
        return { reply: "harnesses", harnesses: [{ id: "pi", displayName: "Pi", installed: true, supportsMcp: true, canGenerateImages: false }] };
      case "models":
        return {
          reply: "models",
          harness: call.harness,
          listing: {
            models: [{ id: "luna", provider: "openai", label: "Luna", efforts: ["low", "high"], defaultEffort: "low", markedDefault: true }],
            readAt: 1,
            freshness: { state: "fresh" },
            how: "mock",
          },
          read: "tok.pi",
        };
      case "defaultCounselGet":
        return { reply: "defaultCounsel", config: counsel };
      case "defaultCounselSet":
        counsel = call.config;
        return { reply: "defaultCounsel", config: counsel };
      case "defaultTeamGet":
        return { reply: "defaultTeam", members: start.team ?? null, revision: start.team ? "r1" : null };
      case "globalRulesGet":
        return {
          reply: "globalRules",
          settings: { rules, blockMaxBytes: 2500, builtIn: { all: "For all.", roles: [{ role: "counsel", text: "Counsel's own." }], consensusCoordinator: "Compare, never vote." } },
        };
      case "globalRulesSet":
        rules = { ...rules, consensusCoordinator: call.consensus_coordinator ?? rules.consensusCoordinator ?? "" };
        return { reply: "globalRules", settings: { rules, blockMaxBytes: 2500 } };
      case "memberAdd":
        return { reply: "member", member: member(call.name, { isConsensusCoordinator: call.is_consensus_coordinator ?? false, held }) };
      case "memberConsensusSet":
        return { reply: "member", member: member(call.name, { inConsensus: call.in_consensus }) };
      case "memberRemove":
        return { reply: "memberRemoved", name: call.name };
      case "projectStart":
        return { reply: "projectStarted", project: board().project, chief_failed: null, not_started: [] };
      default:
        return null;
    }
  };
  const bridge: Bridge = {
    onEvent: () => () => undefined,
    request: async (req): Promise<HostResponse> => {
      if (req.op !== "board") return { kind: "ok" };
      calls.push(req.call);
      if (refusal !== null && !req.call.call.endsWith("Get")) {
        const message = refusal;
        refusal = null;
        return { kind: "error", code: "refused", message };
      }
      const said = reply(req.call);
      return said ? { kind: "board", reply: said } : { kind: "ok" };
    },
  };
  const sent = <C extends BoardCall["call"]>(call: C) => calls.filter((one): one is Extract<BoardCall, { call: C }> => one.call === call);
  return { bridge, calls, sent, saved: () => counsel, refuseNext: (why: string) => (refusal = why), holdHired: (why: string) => (held = why) };
}

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

async function mount(element: React.ReactElement) {
  act(() => root?.unmount());
  const page = document.createElement("div");
  document.body.replaceChildren(page);
  root = createRoot(page);
  await act(async () => root?.render(element));
  await act(async () => undefined);
  return page;
}
const settings = (host: ReturnType<typeof makeHost>, section: SettingsSection, onClose = () => undefined) =>
  mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={HOST} initialSection={section} onClose={onClose} />);

const button = (page: Element, words: string) => {
  const found = [...page.querySelectorAll<HTMLButtonElement>("button")].find((one) => one.textContent?.trim() === words || one.getAttribute("aria-label") === words);
  if (!found) throw new Error(`no button ${words}`);
  return found;
};
const press = (page: Element, words: string) => act(async () => button(page, words).click());
const field = (page: Element, label: string) => {
  const found = page.querySelector<HTMLInputElement>(`[aria-label="${label}"], [name="${label}"]`);
  if (!found) throw new Error(`no ${label}`);
  return found;
};
const set = async (el: HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement, value: string) => {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), "value")?.set?.call(el, value);
    el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
};

describe("a form's Counsels and what is saved of them", () => {
  it("goes there and back unchanged, and counts each place that differs", () => {
    const drafts = draftsFromDefault(SAVED);
    expect(defaultFromDrafts(drafts)).toEqual(SAVED);
    expect(countDirtyCounsels(SAVED, drafts)).toBe(0);
    expect(countDirtyCounsels(null, NO_COUNSELS)).toBe(0);
    expect(countDirtyCounsels(SAVED, { ...drafts, counsels: drafts.counsels.slice(0, 1) })).toBe(1);
    // Without its Coordinator no Counsel takes part: ada changes with it, and bob does not.
    expect(countDirtyCounsels(SAVED, { ...drafts, coordinator: null })).toBe(2);
    expect(defaultFromDrafts({ ...drafts, coordinator: null }).counsels.map((one) => one.inConsensus)).toEqual([false, false]);
  });

  it("offers the Coordinator a name no one has", () => {
    expect(nextCoordinatorName(["chief"])).toBe("coordinator");
    expect(nextCoordinatorName(["coordinator"])).toBe("coordinator2");
    expect(nextCoordinatorName(["coordinator", "coordinator2"])).toBe("coordinator3");
  });
});

describe("Settings with several sections edited", () => {
  it("names them as a sentence lists them before anything is discarded", async () => {
    const host = makeHost({ team: [WORKER] });
    const page = await settings(host, "rules");
    await set(page.querySelector<HTMLTextAreaElement>("textarea.rules-text")!, "Typed.");
    await press(page, "Default Counsel & Consensus");
    await press(page, "Hire Counsel");
    await press(page, "Close");
    expect(page.querySelector(".settings-leave")?.textContent).toContain("Global rules (1) and Default Counsel & Consensus (1) have unsaved changes.");
    await press(page, "Keep editing");
    await press(page, "Default team");
    await press(page, "Add light tester");
    await press(page, "Close");
    expect(page.querySelector(".settings-leave")?.textContent).toContain("Global rules (1), Default team (1) and Default Counsel & Consensus (1) have unsaved changes.");
  });
});

describe("Global rules → Consensus Coordinator", () => {
  it("shows its built-in rules read-only, and saves its own block with no other", async () => {
    const host = makeHost({ rules: { all: "", roles: [{ role: "counsel", text: "Counsel rules." }] } });
    const page = await settings(host, "rules");
    await act(async () => page.querySelector<HTMLElement>('.rules-entry[data-key="consensusCoordinator"]')!.click());
    expect(page.querySelector("#rules-editor-title")?.textContent).toBe("Consensus Coordinator");
    await press(page, "Built-in instructions for Consensus Coordinator");
    expect(page.querySelector(".rules-builtin-text")?.textContent).toBe("Compare, never vote.");
    const text = () => page.querySelector<HTMLTextAreaElement>("textarea.rules-text")!;
    expect(text().value).toBe("");
    await set(text(), "Always show the count.");
    await press(page, "Save");
    expect(host.sent("globalRulesSet")).toEqual([{ call: "globalRulesSet", consensus_coordinator: "Always show the count." }]);
    expect(page.querySelector(".rules-saved")?.textContent).toContain("Saved 1 block.");

    await press(page, "Clear block");
    await press(page, "Save");
    expect(host.sent("globalRulesSet").at(-1)).toEqual({ call: "globalRulesSet", consensus_coordinator: "" });
    await act(async () => page.querySelector<HTMLElement>('.rules-entry[data-key="counsel"]')!.click());
    expect(text().value).toBe("Counsel rules.");
  });
});

describe("Settings → Default Counsel & Consensus", () => {
  it("says it only fills in New project, and saves apart from the Default Team", async () => {
    const host = makeHost();
    const page = await settings(host, "defaultCounsel");
    const panel = page.querySelector<HTMLElement>("#settings-panel-defaultCounsel")!;
    expect(panel.textContent).toContain("Only pre-fills the New project dialog. Saving never changes existing projects.");
    expect(button(panel, "Save").disabled).toBe(true);

    await press(panel, "Hire Counsel");
    expect(panel.textContent).toContain("Choose a harness for Counsel.");
    await set(field(panel, "Harness for Counsel"), "pi");
    // With no Coordinator there is no group to take part in, and nothing to disclose.
    expect(panel.querySelector('.in-consensus, [role="note"]')).toBeNull();
    await press(panel, "Add Consensus Coordinator");
    await set(field(panel, "Harness for the Consensus Coordinator"), "pi");
    expect(panel.querySelector('[role="note"]')?.textContent).toContain(CONSENSUS_PRIVACY);
    // Adding a Coordinator automatically checks existing Counsels (the person can still uncheck).
    expect(field(panel, "Include Counsel in Consensus").checked).toBe(true);
    expect(page.querySelector("#settings-tab-defaultCounsel .settings-tab-flag")?.textContent).toBe("2 unsaved");
    await press(panel, "Save");

    const luna = { harness: "pi", model: "openai/luna", effort: "low", modelName: "openai/luna", args: [] };
    expect(host.sent("defaultCounselSet")).toEqual([
      { call: "defaultCounselSet", config: { coordinator: luna, counsels: [{ name: "counsel", ...luna, inConsensus: true }] } },
    ]);
    expect(host.calls.some((one) => one.call.startsWith("defaultTeam") || one.call === "teamApplyDefault")).toBe(false);
    expect(panel.textContent).toContain("Saved for new projects. No existing project was changed.");
    expect(page.querySelector(".settings-tab-flag")).toBeNull();
  });

  it("opens on what is saved, asks before losing an edit, and keeps it through a refusal", async () => {
    const host = makeHost({ counsel: SAVED });
    const onClose = vi.fn();
    const page = await settings(host, "defaultCounsel", onClose as () => undefined);
    const panel = page.querySelector<HTMLElement>("#settings-panel-defaultCounsel")!;
    expect(["Name of Counsel 1", "Name of Counsel 2"].map((label) => field(panel, label).value)).toEqual(["ada", "bob"]);
    expect(["Counsel 1", "Counsel 2"].map((about) => field(panel, `Include ${about} in Consensus`).checked)).toEqual([true, false]);
    // Read tokens stamped on what is saved are no change of the person's.
    expect(panel.textContent).toContain("No unsaved changes.");

    await press(panel, "Remove Consensus Coordinator");
    await press(page, "Close");
    expect(onClose).not.toHaveBeenCalled();
    expect(page.querySelector(".settings-leave")?.textContent).toContain("Default Counsel & Consensus has 2 unsaved changes.");
    await press(page, "Keep editing");
    host.refuseNext("the disk is full");
    await press(panel, "Save");
    expect(panel.querySelector('[role="alert"]')?.textContent).toBe("Not saved: the disk is full");
    expect(host.saved()).toEqual(SAVED);
    await press(panel, "Discard");
    expect(panel.querySelector('.leader-card[data-coordinator="true"]')).not.toBeNull();
    expect(panel.textContent).toContain("No unsaved changes.");
  });
});

describe("New project with Consensus", () => {
  const open = (host: ReturnType<typeof makeHost>) => mount(<NewProjectDialog bridge={host.bridge} host={HOST} onStarted={() => undefined} onClose={() => undefined} />);
  const start = async (page: HTMLElement) => {
    await set(field(page, "directory"), "/work/new");
    await set(field(page, "Harness for the Chief"), "pi");
    await press(page, "Start project");
  };
  const marks = (host: ReturnType<typeof makeHost>) =>
    host.sent("projectStart")[0]!.members.map(({ name, role, isConsensusCoordinator, inConsensus }) => [name, role, isConsensusCoordinator, inConsensus]);

  it("starts filled in from the Default Counsel, with no Default Team, and touches no other project", async () => {
    const host = makeHost({ counsel: SAVED });
    const page = await open(host);
    expect(page.textContent).toContain("default Counsel & Consensus: edit any of it below.");
    expect(page.querySelector('[role="note"]')?.textContent).toContain(CONSENSUS_PRIVACY);
    // A Coordinator starts a session of its own: only the Chief and the Counsels may continue one.
    expect([...page.querySelectorAll<HTMLElement>("input[data-session-id-for]")].map((one) => one.dataset.sessionIdFor)).not.toContain("the Consensus Coordinator");
    await start(page);
    expect(marks(host)).toEqual([
      ["chief", "chief", undefined, undefined],
      ["ada", "counsel", undefined, true],
      ["bob", "counsel", undefined, undefined],
      ["coordinator", "counsel", true, undefined],
    ]);
    expect(host.sent("projectStart")[0]!.members.at(-1)).toMatchObject({ model: "openai/luna", effort: "high", args: ["--calm"], read: "tok.pi", tier: null });
    expect(host.calls.filter((one) => !["harnesses", "models", "defaultTeamGet", "defaultCounselGet", "projectStart"].includes(one.call))).toEqual([]);
  });

  it("takes the Default Team alone where no Default Counsel is saved, and offers Consensus still", async () => {
    const host = makeHost({ team: [WORKER] });
    const page = await open(host);
    expect(page.querySelectorAll('.leader-card[data-role="counsel"]').length).toBe(0);
    expect(page.querySelector('[role="note"]')).toBeNull();
    await press(page, "Add Consensus Coordinator");
    await set(field(page, "Harness for the Consensus Coordinator"), "pi");
    await press(page, "Hire Counsel");
    await set(field(page, "Harness for Counsel"), "pi");
    // A Counsel added while a Coordinator is present starts included, and can be unchecked.
    expect(field(page, "Include Counsel in Consensus").checked).toBe(true);
    await act(async () => field(page, "Include Counsel in Consensus").click());
    expect(field(page, "Include Counsel in Consensus").checked).toBe(false);
    await press(page, "Remove Consensus Coordinator");
    expect(page.querySelector('.in-consensus, [role="note"]')).toBeNull();
    await start(page);
    expect(marks(host)).toEqual([
      ["chief", "chief", undefined, undefined],
      ["counsel", "counsel", undefined, undefined],
      ["w1", "worker", undefined, undefined],
    ]);
  });
});

describe("Project settings with Consensus", () => {
  const open = (host: ReturnType<typeof makeHost>, view: BoardView, onChanged = () => undefined) =>
    mount(<ProjectSettingsDialog bridge={host.bridge} board={view} onChanged={onChanged} onClose={() => undefined} />);

  it("adds a Coordinator beside three Counsels, by its mark, and discloses the shared session as it does", async () => {
    const host = makeHost();
    const page = await open(host, board(member("c1"), member("c2"), member("c3")));
    expect(page.querySelector('.in-consensus, [role="note"]')).toBeNull();
    await press(page, "Add Consensus Coordinator");
    expect(page.querySelector('[role="note"]')?.textContent).toContain(CONSENSUS_PRIVACY);
    expect(page.querySelector(".staff-add-title")?.textContent).toBe("Add Consensus Coordinator");
    expect(field(page, "Name of the team member").value).toBe("coordinator");
    expect(page.querySelector("input[data-session-id-for]")).toBeNull();
    await set(page.querySelector<HTMLSelectElement>('select[aria-label^="Harness for"]')!, "pi");
    await press(page, "Add");
    expect(host.sent("memberAdd")).toEqual([
      expect.objectContaining({ call: "memberAdd", name: "coordinator", role: "counsel", harness: "pi", model: "openai/luna", is_consensus_coordinator: true }),
    ]);
    // Adding a Coordinator automatically opts in every existing regular Counsel.
    expect(host.sent("memberConsensusSet")).toEqual([
      { call: "memberConsensusSet", name: "c1", in_consensus: true },
      { call: "memberConsensusSet", name: "c2", in_consensus: true },
      { call: "memberConsensusSet", name: "c3", in_consensus: true },
    ]);
    expect(page.textContent).toContain("Added @coordinator as Consensus Coordinator.");
  });

  it("auto-checks a newly hired Counsel when a Coordinator exists, while allowing unchecking before hire", async () => {
    const host = makeHost();
    const page = await open(host, board(member("lead", { isConsensusCoordinator: true })));
    await press(page, "Hire Counsel");
    expect(field(page, "Include @counsel in Consensus").checked).toBe(true);
    await set(page.querySelector<HTMLSelectElement>('select[aria-label^="Harness for"]')!, "pi");
    await press(page, "Hire");
    expect(host.sent("memberAdd")).toEqual([
      expect.objectContaining({ call: "memberAdd", name: "counsel", role: "counsel", harness: "pi", in_consensus: true }),
    ]);

    await press(page, "Hire Counsel");
    await act(async () => field(page, "Include @counsel in Consensus").click());
    expect(field(page, "Include @counsel in Consensus").checked).toBe(false);
    await set(page.querySelector<HTMLSelectElement>('select[aria-label^="Harness for"]')!, "pi");
    await press(page, "Hire");
    expect(host.sent("memberAdd")[1]).toEqual(
      expect.objectContaining({ call: "memberAdd", name: "counsel", role: "counsel", harness: "pi" }),
    );
    expect(host.sent("memberAdd")[1]?.in_consensus).toBeUndefined();
  });

  it("says a Coordinator that did not start was added and why, never that a Counsel was hired", async () => {
    const host = makeHost();
    host.holdHired("pi is not installed");
    const page = await open(host, board(member("c1")));
    await press(page, "Add Consensus Coordinator");
    await set(page.querySelector<HTMLSelectElement>('select[aria-label^="Harness for"]')!, "pi");
    await press(page, "Add");
    expect(page.textContent).toContain("Added @coordinator as Consensus Coordinator, but failed to start: pi is not installed");
    expect(page.textContent).not.toContain("Hired @");
  });

  it("includes a Counsel and leaves it private again, and says a refusal", async () => {
    const host = makeHost();
    const onChanged = vi.fn();
    const page = await open(host, board(member("c1", { inConsensus: true }), member("c2"), member("lead", { isConsensusCoordinator: true })), onChanged as () => undefined);
    expect(page.querySelector('[role="note"]')?.textContent).toContain(CONSENSUS_PRIVACY);
    expect(page.querySelector(".leader-empty-label")?.textContent).toBe("Counsel (2/3)");
    expect([...page.querySelectorAll<HTMLInputElement>(".in-consensus input")].map((one) => one.checked)).toEqual([true, false]);
    await act(async () => field(page, "Include @c2 in Consensus").click());
    await act(async () => field(page, "Include @c1 in Consensus").click());
    expect(host.sent("memberConsensusSet")).toEqual([
      { call: "memberConsensusSet", name: "c2", in_consensus: true },
      { call: "memberConsensusSet", name: "c1", in_consensus: false },
    ]);
    expect(onChanged).toHaveBeenCalledTimes(2);
    host.refuseNext("a round is active");
    await act(async () => field(page, "Include @c2 in Consensus").click());
    expect(page.textContent).toContain("a round is active");
  });

  it("removes the Coordinator after asking, and leaves each Counsel independent", async () => {
    const host = makeHost();
    const page = await open(host, board(member("c1", { inConsensus: true }), member("lead", { isConsensusCoordinator: true })));
    await press(page, "Remove lead");
    expect(page.querySelector(".slot-fire-confirm")?.textContent).toContain("Consensus ends, and every Counsel is independent again.");
    expect(host.sent("memberRemove")).toEqual([]);
    await press(page, "Confirm remove lead");
    expect(host.sent("memberRemove")).toEqual([expect.objectContaining({ call: "memberRemove", name: "lead" })]);
    expect(page.textContent).toContain("Removed @lead (Consensus Coordinator).");

    const after = await open(host, board(member("c1", { inConsensus: true })));
    expect(after.querySelector('.in-consensus, [role="note"]')).toBeNull();
    expect(button(after, "Add Consensus Coordinator").disabled).toBe(false);
  });
});
