// @vitest-environment jsdom
// Setting up Consensus: the Coordinator's rules in a rule set, Settings → Default Counsel & Consensus,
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
import type { RuleSetView } from "../bindings/RuleSetView";
import type { Bridge } from "../host/bridge";
import { OFFERED_SETS, ruleSetsReply } from "../host/fixtureRules";
import type { HostIdentityInfo } from "../host/link";
import { CONSENSUS_PRIVACY } from "./consensus";
import { countDirtyCounsels, defaultFromDrafts, draftsFromDefault, missingFromDefaultCounsel, NO_COUNSELS, nextCoordinatorName } from "./defaultCounsel";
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
  capabilities: ["update-readiness", "member-mcp"],
};

const LUNA = { harness: "pi", model: "openai/luna", effort: "high", modelName: "openai/luna", args: [] };
const SAVED: DefaultCounsel = {
  coordinator: { ...LUNA, args: ["--calm"] },
  counsels: [
    { name: "ada", ...LUNA, inConsensus: true },
    { name: "bob", ...LUNA, effort: "low", inConsensus: false },
  ],
};
/** One for every Counsel place a project has. */
const FULL: DefaultCounsel = {
  ...SAVED,
  counsels: [...SAVED.counsels, ...["cyd", "dov", "eve", "fay", "gus", "hal", "ivy", "jon", "kay", "leo"].map((name) => ({ name, ...LUNA, inConsensus: true }))],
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

function makeHost(start: { counsel?: DefaultCounsel | null; noDefaultCounsel?: boolean; team?: MemberSpec[] | null; rules?: GlobalRules } = {}) {
  let counsel = start.counsel ?? null;
  /** The person's own rule set. */
  let house: RuleSetView = { id: "own-1", name: "House", builtIn: false, revision: "r1", rules: start.rules ?? { all: "", roles: [] } };
  const ruleSets = () => ruleSetsReply([...OFFERED_SETS, house]);
  let refusal: string | null = null;
  let held: string | null = null;
  const refusedNames = new Map<string, string>();
  const calls: BoardCall[] = [];
  const reply = (call: BoardCall): Extract<HostResponse, { kind: "board" }>["reply"] | null => {
    switch (call.call) {
      case "harnesses":
        return { reply: "harnesses", harnesses: [{ id: "pi", displayName: "Pi", installed: true, supportsMcp: true, canGenerateImages: false, canGenerateVideos: false }] };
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
        return start.noDefaultCounsel ? null : { reply: "defaultCounsel", config: counsel };
      case "defaultCounselSet":
        counsel = call.config;
        return { reply: "defaultCounsel", config: counsel };
      case "defaultTeamGet":
        return { reply: "defaultTeam", members: start.team ?? null, revision: start.team ? "r1" : null };
      case "ruleSetsList":
        return { ...ruleSets(), built_in: { all: "For all.", roles: [{ role: "counsel", text: "Counsel's own." }], consensusCoordinator: "Compare, never vote." } };
      case "ruleSetSave":
        house = { ...house, rules: call.rules };
        return { ...ruleSets(), reply: "ruleSetSaved", set: house };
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
      const notThisOne = "name" in req.call && typeof req.call.name === "string" ? refusedNames.get(req.call.name) : undefined;
      if (notThisOne) return { kind: "error", code: "refused", message: notThisOne };
      const said = reply(req.call);
      return said ? { kind: "board", reply: said } : { kind: "ok" };
    },
  };
  const sent = <C extends BoardCall["call"]>(call: C) => calls.filter((one): one is Extract<BoardCall, { call: C }> => one.call === call);
  return { bridge, calls, sent, saved: () => counsel, refuseNext: (why: string) => (refusal = why), refuseFor: (name: string, why: string) => refusedNames.set(name, why), holdHired: (why: string) => (held = why) };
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
  mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" initialSection={section} onClose={onClose} />);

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

describe("the seats of the Default Counsel a project lacks", () => {
  const chief = member("chief", { role: "chief" });
  const lead = member("lead", { isConsensusCoordinator: true });
  const some = (...names: string[]) => names.map((name) => member(name));
  const lacks = (saved: DefaultCounsel | null, ...members: MemberView[]) => {
    const { coordinator, joining, optIn, counsels, noRoom, total } = missingFromDefaultCounsel(saved, [chief, ...members]);
    return { coordinator: coordinator?.name ?? null, joining, optIn, counsels: counsels.map(({ draft, inConsensus }) => [draft.name, inConsensus]), noRoom, total };
  };
  const NOTHING = { coordinator: null, joining: [], optIn: [], counsels: [], noRoom: [], total: 0 };

  it("is all of them in a project with a Chief alone, as they are saved", () => {
    const twelve = [
      ["ada", true],
      ["bob", false],
      ["cyd", true],
      ["dov", true],
      ["eve", true],
      ["fay", true],
      ["gus", true],
      ["hal", true],
      ["ivy", true],
      ["jon", true],
      ["kay", true],
      ["leo", true],
    ];
    expect(lacks(FULL)).toEqual({ coordinator: "coordinator", joining: [], optIn: [], counsels: twelve, noRoom: [], total: 13 });
    const { coordinator, counsels } = missingFromDefaultCounsel(FULL, [chief]);
    expect(coordinator).toMatchObject({ harness: "pi", model: "openai/luna", effort: "high", args: ["--calm"] });
    expect(counsels[1]!.draft).toMatchObject({ harness: "pi", model: "openai/luna", effort: "low", args: [] });
  });

  it("is nothing with no default, an empty one, or every place taken, naming who has none", () => {
    expect(lacks(null)).toEqual(NOTHING);
    expect(lacks({ coordinator: null, counsels: [] })).toEqual(NOTHING);
    expect(lacks(FULL, ...some("n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y"), lead)).toEqual({
      ...NOTHING,
      noRoom: ["ada", "bob", "cyd", "dov", "eve", "fay", "gus", "hal", "ivy", "jon", "kay", "leo"],
    });
    expect(lacks(FULL, ...some("ada", "bob", "cyd", "dov", "eve", "fay", "gus", "hal", "ivy", "jon", "kay", "leo"), lead)).toEqual(NOTHING);
  });

  it("leaves out a Counsel there by name, whatever its case, and stops at twelve", () => {
    expect(lacks(FULL, member("Ada"), lead).counsels).toEqual([
      ["bob", false],
      ["cyd", true],
      ["dov", true],
      ["eve", true],
      ["fay", true],
      ["gus", true],
      ["hal", true],
      ["ivy", true],
      ["jon", true],
      ["kay", true],
      ["leo", true],
    ]);
    expect(lacks(FULL, ...some("own", "BOB"), lead)).toMatchObject({
      counsels: [["ada", true], ["cyd", true], ["dov", true], ["eve", true], ["fay", true], ["gus", true], ["hal", true], ["ivy", true], ["jon", true], ["kay", true]],
      noRoom: ["leo"],
      total: 10,
    });
  });

  it("is the Coordinator alone beside twelve Counsels, under a name no one has", () => {
    const joining = ["ada", "cyd", "dov", "eve", "fay", "gus", "hal", "ivy", "jon", "kay", "leo"];
    expect(lacks(FULL, ...some("ada", "bob", "cyd", "dov", "eve", "fay", "gus", "hal", "ivy", "jon", "kay", "leo"))).toEqual({
      ...NOTHING,
      coordinator: "coordinator",
      joining,
      optIn: joining,
      total: 1,
    });
    expect(lacks(FULL, ...some("ada", "bob", "cyd", "dov", "eve", "fay", "gus", "hal", "ivy", "jon", "kay", "Coordinator")).coordinator).toBe("coordinator2");
    // A Counsel saved under that name keeps it, as in New project.
    const named: DefaultCounsel = { ...SAVED, counsels: [{ name: "coordinator", ...LUNA, inConsensus: true }] };
    expect(lacks(named)).toMatchObject({ coordinator: "coordinator2", counsels: [["coordinator", true]] });
  });

  it("gives a Counsel another name where a worker has its own, and knows it by that name after", () => {
    const worker = member("Ada", { role: "worker", tier: "standard" });
    expect(lacks(SAVED, worker, lead).counsels).toEqual([["ada1", true], ["bob", false]]);
    expect(lacks(SAVED, worker, lead, member("ada1"), member("bob"))).toEqual(NOTHING);
  });

  it("names each Counsel that takes part again by the mark a removed Coordinator left, and gives it none", () => {
    const marked = { inConsensus: true };
    // Even one saved as private: its mark, not the default, decides.
    expect(lacks(SAVED, member("ada", marked), member("bob", marked), member("own"))).toMatchObject({ joining: ["ada", "bob", "own"], optIn: ["own"] });
    expect(lacks(SAVED, member("ada", marked), lead)).toMatchObject({ joining: [], optIn: [] });
  });

  it("keeps a Counsel saved as private so under the other name a worker's made it take", () => {
    const worker = member("bob", { role: "worker", tier: "standard" });
    expect(lacks(SAVED, worker, member("ada"), member("bob1"))).toMatchObject({ coordinator: "coordinator", counsels: [], joining: ["ada"], optIn: ["ada"] });
  });

  it("brings Counsels into Consensus with a first Coordinator only, and none saved as private", () => {
    expect(lacks(SAVED, member("ada"), member("bob"), member("own")).optIn).toEqual(["ada", "own"]);
    expect(lacks(SAVED, member("own"), lead)).toMatchObject({ joining: [], optIn: [] });
    // With no Coordinator, saved or there, there is no group to take part in.
    expect(lacks({ ...SAVED, coordinator: null })).toMatchObject({ coordinator: null, counsels: [["ada", false], ["bob", false]] });
  });
});

describe("Settings with several sections edited", () => {
  it("names them as a sentence lists them before anything is discarded", async () => {
    const host = makeHost({ team: [WORKER] });
    const page = await settings(host, "rules");
    await set(page.querySelector<HTMLSelectElement>('select[aria-label="Rule set"]')!, "own-1");
    await set(page.querySelector<HTMLTextAreaElement>("textarea.rules-text")!, "Typed.");
    await press(page, "Default Counsel & Consensus");
    await press(page, "Hire Counsel");
    await press(page, "Close");
    expect(page.querySelector(".settings-leave")?.textContent).toContain("Rules (1) and Default Counsel & Consensus (1) have unsaved changes.");
    await press(page, "Keep editing");
    await press(page, "Default team");
    await press(page, "Add light tester");
    await press(page, "Close");
    expect(page.querySelector(".settings-leave")?.textContent).toContain("Rules (1), Default team (1) and Default Counsel & Consensus (1) have unsaved changes.");
  });
});

describe("A rule set → Consensus Coordinator", () => {
  it("shows its built-in rules read-only, and saves its own block, every other as it was", async () => {
    const host = makeHost({ rules: { all: "", roles: [{ role: "counsel", text: "Counsel rules." }] } });
    const page = await settings(host, "rules");
    await set(page.querySelector<HTMLSelectElement>('select[aria-label="Rule set"]')!, "own-1");
    await act(async () => page.querySelector<HTMLElement>('.rules-entry[data-key="consensusCoordinator"]')!.click());
    expect(page.querySelector(".rules-editor h3")?.textContent).toBe("Consensus Coordinator");
    await press(page, "Built-in instructions for Consensus Coordinator");
    expect(page.querySelector(".rules-builtin-text")?.textContent).toBe("Compare, never vote.");
    const text = () => page.querySelector<HTMLTextAreaElement>("textarea.rules-text")!;
    expect(text().value).toBe("");
    await set(text(), "Always show the count.");
    await press(page, "Save");
    const roles = [{ role: "counsel", text: "Counsel rules." }];
    expect(host.sent("ruleSetSave").map((call) => call.rules)).toEqual([{ all: "", roles, consensusCoordinator: "Always show the count." }]);
    expect(page.querySelector(".rules-saved")?.textContent).toContain("Saved 1 block.");

    await press(page, "Clear block");
    await press(page, "Save");
    expect(host.sent("ruleSetSave").at(-1)?.rules).toEqual({ all: "", roles });
    await act(async () => page.querySelector<HTMLElement>('.rules-entry[data-key="counsel"]')!.click());
    expect(text().value).toBe("Counsel rules.");
  });
});

describe("Settings → Default Counsel & Consensus", () => {
  it("says what it is for, and saves apart from the Default Team", async () => {
    const host = makeHost();
    const page = await settings(host, "defaultCounsel");
    const panel = page.querySelector<HTMLElement>("#settings-panel-defaultCounsel")!;
    expect(panel.textContent).toContain("Pre-fills New project, and can be applied to missing seats in Thread settings. Saving never changes existing projects.");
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

  it("holds twelve Counsels beside the Coordinator, then offers no more, and saves them all", async () => {
    const host = makeHost({ counsel: { ...FULL, counsels: FULL.counsels.slice(0, 11) } });
    const panel = (await settings(host, "defaultCounsel")).querySelector<HTMLElement>("#settings-panel-defaultCounsel")!;
    expect(panel.querySelector(".leader-empty-label")?.textContent).toBe("Counsel (11/12)");
    await press(panel, "Hire Counsel");
    expect(panel.querySelector(".leader-empty")).toBeNull();
    await set(field(panel, "Harness for Counsel 12"), "pi");
    await press(panel, "Save");
    expect(host.saved()?.coordinator).not.toBeNull();
    expect(host.saved()?.counsels.map((one) => [one.name, one.inConsensus])).toEqual([
      ["ada", true],
      ["bob", false],
      ["cyd", true],
      ["dov", true],
      ["eve", true],
      ["fay", true],
      ["gus", true],
      ["hal", true],
      ["ivy", true],
      ["jon", true],
      ["kay", true],
      ["counsel", true],
    ]);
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
    expect(host.calls.filter((one) => !["harnesses", "models", "defaultTeamGet", "defaultCounselGet", "ruleSetsList", "projectStart"].includes(one.call))).toEqual([]);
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

describe("Thread settings with Consensus", () => {
  const open = (host: ReturnType<typeof makeHost>, view: BoardView, onChanged = () => undefined) =>
    mount(<ProjectSettingsDialog bridge={host.bridge} board={view} onChanged={onChanged} onClose={() => undefined} />);

  it("adds a Coordinator beside twelve Counsels, by its mark, and discloses the shared session as it does", async () => {
    const twelve = ["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12"];
    const host = makeHost();
    const page = await open(host, board(...twelve.map((name) => member(name))));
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
    expect(host.sent("memberConsensusSet")).toEqual(twelve.map((name) => ({ call: "memberConsensusSet", name, in_consensus: true })));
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
    expect(page.querySelector(".leader-empty-label")?.textContent).toBe("Counsel (2/12)");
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

describe("Thread settings → Leadership → Apply default", () => {
  const APPLY = "Apply default Counsel & Consensus";
  const show = (host: ReturnType<typeof makeHost>, view: BoardView, onChanged: () => void = () => undefined) =>
    mount(<ProjectSettingsDialog bridge={host.bridge} board={view} onChanged={onChanged} onClose={() => undefined} />);
  const leadership = (page: HTMLElement) => page.querySelector<HTMLElement>("fieldset.project-section")!;
  const summary = (page: HTMLElement) => leadership(page).querySelector(".team-section-copy .dialog-note")?.textContent;
  const changes = (host: ReturnType<typeof makeHost>) =>
    host.calls.flatMap((one) => (one.call === "memberAdd" || one.call === "memberConsensusSet" ? [[one.call, one.name]] : []));

  it("adds the Coordinator first, then each Counsel, and says so", async () => {
    const host = makeHost({ counsel: SAVED });
    const onChanged = vi.fn();
    const page = await show(host, board(), onChanged);
    expect(summary(page)).toBe("This thread lacks 2 Counsels and the Consensus Coordinator of this host's default Counsel & Consensus.");
    expect(button(page, APPLY).title).toContain("@coordinator (Pi · openai/luna · high · args: --calm), @ada (Pi · openai/luna · high), @bob");
    // No one's private session is brought into a group by it, so there is nothing to disclose yet.
    expect(page.querySelector('[role="note"]')).toBeNull();
    await press(page, "Hire Counsel");
    await press(page, APPLY);

    const luna = { call: "memberAdd", role: "counsel", harness: "pi", model: "openai/luna", read: "tok.pi", tier: null };
    expect(host.sent("memberAdd")).toEqual([
      { ...luna, name: "coordinator", effort: "high", args: ["--calm"], is_consensus_coordinator: true },
      { ...luna, name: "ada", effort: "high", args: [], in_consensus: true },
      { ...luna, name: "bob", effort: "low", args: [] },
    ]);
    expect(host.sent("memberConsensusSet")).toEqual([]);
    expect(onChanged).toHaveBeenCalledTimes(1);
    expect(leadership(page).querySelector('[role="status"]')?.textContent).toBe("Added @coordinator, @ada and @bob.");
    expect(page.querySelector(".staff-add")).toBeNull();
  });

  it("adds a whole default of twelve Counsels and their Coordinator, each once", async () => {
    const host = makeHost({ counsel: FULL });
    const page = await show(host, board());
    expect(summary(page)).toBe("This thread lacks 12 Counsels and the Consensus Coordinator of this host's default Counsel & Consensus.");
    await press(page, APPLY);
    expect(host.sent("memberAdd").map((one) => [one.name, one.in_consensus ?? false])).toEqual([
      ["coordinator", false],
      ["ada", true],
      ["bob", false],
      ["cyd", true],
      ["dov", true],
      ["eve", true],
      ["fay", true],
      ["gus", true],
      ["hal", true],
      ["ivy", true],
      ["jon", true],
      ["kay", true],
      ["leo", true],
    ]);
    expect(leadership(page).querySelector('[role="status"]')?.textContent).toBe(
      "Added @coordinator, @ada, @bob, @cyd, @dov, @eve, @fay, @gus, @hal, @ivy, @jon, @kay and @leo.",
    );
  });

  it("adds only what is missing, includes the Counsels there once the group is, and discloses that before", async () => {
    const host = makeHost({ counsel: SAVED });
    const page = await show(host, board(member("own"), member("bob")));
    expect(summary(page)).toBe("This thread lacks 1 Counsel and the Consensus Coordinator of this host's default Counsel & Consensus. Applying it also includes @own in Consensus.");
    expect(page.querySelector('[role="note"]')?.textContent).toContain(CONSENSUS_PRIVACY);
    await press(page, APPLY);
    // bob is saved as private, and stays so.
    expect(changes(host)).toEqual([["memberAdd", "coordinator"], ["memberConsensusSet", "own"], ["memberAdd", "ada"]]);
    expect(host.calls.some((one) => one.call === "memberChange" || one.call === "memberRemove")).toBe(false);
  });

  it("discloses Counsels still marked from a Coordinator removed before, and does not mark them again", async () => {
    const host = makeHost({ counsel: SAVED });
    const page = await show(host, board(member("ada", { inConsensus: true }), member("bob")));
    expect(summary(page)).toBe("This thread lacks the Consensus Coordinator of this host's default Counsel & Consensus. Applying it also includes @ada in Consensus.");
    expect(page.querySelector('[role="note"]')?.textContent).toContain(CONSENSUS_PRIVACY);
    await press(page, APPLY);
    expect(changes(host)).toEqual([["memberAdd", "coordinator"]]);
  });

  it("stops at the first seat refused, and says what was added and why the rest was not", async () => {
    const host = makeHost({ counsel: SAVED });
    host.refuseFor("ada", "pi is not signed in");
    const onChanged = vi.fn();
    const page = await show(host, board(), onChanged);
    await press(page, APPLY);
    expect(changes(host)).toEqual([["memberAdd", "coordinator"], ["memberAdd", "ada"]]);
    expect(onChanged).toHaveBeenCalledTimes(1);
    expect(leadership(page).querySelector('[role="alert"]')?.textContent).toBe("Added @coordinator. Could not add @ada: pi is not signed in");
    expect(button(page, APPLY).disabled).toBe(false);

    host.refuseFor("coordinator", "the board is busy");
    await press(page, APPLY);
    expect(onChanged).toHaveBeenCalledTimes(1);
    expect(leadership(page).querySelector('[role="alert"]')?.textContent).toBe("Could not add @coordinator: the board is busy");
  });

  it("goes on past a seat that does not start or a Counsel not included, and says both", async () => {
    const host = makeHost({ counsel: { ...SAVED, counsels: SAVED.counsels.slice(0, 1) } });
    host.holdHired("no terminal");
    host.refuseFor("own", "a round is active");
    const page = await show(host, board(member("own")));
    await press(page, APPLY);
    expect(leadership(page).querySelector('[role="alert"]')?.textContent).toBe(
      "Added @coordinator and @ada, but @coordinator failed to start: no terminal; could not include @own: a round is active; @ada failed to start: no terminal.",
    );
  });

  it("holds the section while it runs, and adds no more once the dialog is closed", async () => {
    const host = makeHost({ counsel: SAVED });
    let answer = () => {};
    const bridge: Bridge = {
      ...host.bridge,
      request: async (req) => {
        const said = await host.bridge.request(req);
        if (req.op === "board" && req.call.call === "memberAdd") await new Promise<void>((done) => (answer = done));
        return said;
      },
    };
    const onChanged = vi.fn();
    const page = await mount(<ProjectSettingsDialog bridge={bridge} board={board()} onChanged={onChanged} onClose={() => undefined} />);
    await press(page, APPLY);
    expect(button(page, APPLY).textContent).toBe("Applying…");
    expect(button(page, "Hire Counsel").matches(":disabled")).toBe(true);
    act(() => root?.unmount());
    root = null;
    await act(async () => answer());
    expect(changes(host)).toEqual([["memberAdd", "coordinator"]]);
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  it("has nothing to apply with every seat there, or with no default saved", async () => {
    const whole = await show(makeHost({ counsel: SAVED }), board(member("ada"), member("bob"), member("lead", { isConsensusCoordinator: true })));
    expect(summary(whole)).toBe("All seats from this host's default Counsel & Consensus are present.");
    expect(button(whole, APPLY).disabled).toBe(true);
    const taken = await show(
      makeHost({ counsel: SAVED }),
      board(...["n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y"].map((name) => member(name)), member("lead", { isConsensusCoordinator: true })),
    );
    expect(summary(taken)).toBe("No Counsel place is free for @ada and @bob from this host's default Counsel & Consensus.");
    expect(button(taken, APPLY).disabled).toBe(true);
    for (const counsel of [null, { coordinator: null, counsels: [] }]) {
      const none = await show(makeHost({ counsel }), board());
      expect(summary(none)).toBe("No default Counsel & Consensus saved in App settings yet.");
      expect(button(none, APPLY).disabled).toBe(true);
    }
  });

  it("is not offered by a host that keeps no Default Counsel", async () => {
    const page = await show(makeHost({ noDefaultCounsel: true }), board());
    expect(summary(page)).toBeUndefined();
    expect(page.querySelector(`[aria-label="${APPLY}"]`)).toBeNull();
  });
});
