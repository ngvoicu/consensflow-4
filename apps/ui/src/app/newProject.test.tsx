// @vitest-environment jsdom
// The New project form, drawn for real and pressed: a worker's tier is the person's to choose,
// and the form is not sent until it is chosen; chosen, it is sent with the member.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { HostResponse } from "../bindings/HostResponse";
import type { Bridge } from "../host/bridge";
import { OFFERED_SETS, ruleSetsReply } from "../host/fixtureRules";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import { NewProjectDialog, ProjectSettingsDialog } from "./ProjectDialogs";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
// jsdom draws a dialog but does not open one as a modal.
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const calls: BoardCall[] = [];
let reads = 0;
const bridge: Bridge = {
  onEvent: () => () => undefined,
  request: async (request): Promise<HostResponse> => {
    if (request.op !== "board") {
      return { kind: "ok" };
    }
    calls.push(request.call);
    if (request.call.call === "ruleSetsList") {
      return { kind: "board", reply: ruleSetsReply(OFFERED_SETS) };
    }
    if (request.call.call === "harnesses") {
      return {
        kind: "board",
        reply: {
          reply: "harnesses",
          harnesses: [
            { id: "pi", displayName: "Pi", installed: true, supportsMcp: true, canGenerateImages: false, canGenerateVideos: false },
            { id: "agy", displayName: "Antigravity", installed: true, supportsMcp: false, canGenerateImages: true, canGenerateVideos: false },
            { id: "codex", displayName: "Codex", installed: true, supportsMcp: true, canGenerateImages: true, canGenerateVideos: false },
            { id: "muse", displayName: "Muse Code", installed: true, supportsMcp: true, canGenerateImages: true, canGenerateVideos: true },
            { id: "devin", displayName: "Devin", installed: false, supportsMcp: false, canGenerateImages: false, canGenerateVideos: false },
            { id: "grok", displayName: "Grok Build", installed: true, supportsMcp: false, canGenerateImages: true, canGenerateVideos: true },
          ],
        },
      };
    }
    if (request.call.call === "models") {
      reads += 1;
      if (request.call.harness === "agy") {
        return { kind: "board", reply: { reply: "models", harness: "agy", listing: { models: [], readAt: null, freshness: { state: "stale", why: "agy models: Please sign in to view available models." }, how: "" }, read: null } };
      }
      return {
        kind: "board",
        reply: {
          reply: "models",
          harness: request.call.harness,
          listing: {
            models: [
              { id: "gpt-5.6-luna", provider: "openai", label: "GPT-5.6 Luna", efforts: ["off", "low", "high"], defaultEffort: "low", markedDefault: true },
              { id: "spark-contributor", provider: "meta", label: "Spark", efforts: [], contributor: true },
              { id: "fable", provider: "anthropic", label: "Fable", efforts: ["low", "high"] },
            ],
            readAt: 1,
            freshness: { state: "fresh" },
            how: "pi --mode rpc",
          },
          read: `r.${reads}`,
        },
      };
    }
    return { kind: "error", code: "refused", message: "not here" };
  },
};

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  calls.length = 0;
  reads = 0;
  document.body.replaceChildren();
});

const field = (page: HTMLElement, label: string) => {
  const found = page.querySelector<HTMLInputElement | HTMLSelectElement>(`[aria-label='${label}'], [name='${label}']`);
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
const press = (page: HTMLElement, words: string) => {
  const button = [...page.querySelectorAll("button")].find((one) => one.textContent === words);
  if (!button) throw new Error(`no button ${words}`);
  act(() => button.click());
};

describe("the New project form and hiring from a slot", () => {
  it("locks role and tier when hiring from an empty slot and submits them with the project", async () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />));
    expect(page.querySelector("dialog.dialog-wide")).not.toBeNull();
    set(field(page, "directory"), "/work/p");
    set(field(page, "Harness for the Chief"), "pi");
    const hireTester = page.querySelector<HTMLButtonElement>("button[aria-label='Hire complex tester']");
    expect(hireTester).not.toBeNull();
    act(() => hireTester!.click());
    // Role and tier are locked by the clicked slot: no dropdowns, badge shown.
    expect(page.querySelector("select[aria-label='Role of tester 1']")).toBeNull();
    expect(page.querySelector("select[aria-label='Tier of tester 1']")).toBeNull();
    expect(page.querySelector(".slot-open-row .slot-badge")?.textContent).toBe("Slot: complex tester");
    set(field(page, "Harness for tester 1"), "pi");
    press(page, "Start project");
    await act(async () => undefined);
    const started = calls.find((call) => call.call === "projectStart");
    expect(started && started.call === "projectStart" ? started.members.map((one) => [one.name, one.role, one.tier]) : null).toEqual([
      ["chief", "chief", null],
      ["t1", "tester", "complex"],
    ]);
  });

  it("offers only Muse Code and Grok Build for video and starts five named video designers with the chosen tier, model and effort", async () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />));
    set(field(page, "directory"), "/work/p");
    set(field(page, "Harness for the Chief"), "pi");
    act(() => page.querySelector<HTMLButtonElement>("button[aria-label='Hire complex video designer']")!.click());
    const harness = field(page, "Harness for video designer 1");
    expect([...harness.querySelectorAll("option")].map((one) => one.textContent)).toEqual(["choose one", "Muse Code", "Grok Build"]);
    set(harness, "muse");
    set(field(page, "Model for video designer 1"), "anthropic/fable");
    set(field(page, "Effort for video designer 1"), "high");
    const counts = page.querySelectorAll<HTMLButtonElement>('[aria-label="Instances for video designer 1"] .slot-count-btn');
    expect(counts).toHaveLength(5);
    act(() => counts[4]!.click());
    press(page, "Start project");
    await act(async () => undefined);
    const started = calls.find((call) => call.call === "projectStart");
    expect(started?.members.slice(1)).toMatchObject(
      ["v1", "v2", "v3", "v4", "v5"].map((name) => ({
        name, role: "video", tier: "complex", harness: "muse", model: "anthropic/fable", effort: "high",
      })),
    );
  });

  it("supports up to 12 Counsels with model-wait gating and multi-instance tiered Image designers", async () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />));
    set(field(page, "directory"), "/work/p");
    set(field(page, "Harness for the Chief"), "pi");

    // None to start with; each Hire adds one under the next name, and the empty well goes at the cap (12/12).
    const well = () => page.querySelector(".leader-empty .leader-empty-label")?.textContent ?? null;
    const counselNames = () => [...page.querySelectorAll<HTMLInputElement>('.leader-card[data-role="counsel"] input[aria-label^="Name of"]')].map((one) => one.value);
    const twelve = ["counsel", "counsel2", "counsel3", "counsel4", "counsel5", "counsel6", "counsel7", "counsel8", "counsel9", "counsel10", "counsel11", "counsel12"];
    for (const at of twelve.keys()) {
      expect(well()).toBe(`Counsel (${at}/12)`);
      expect(counselNames()).toEqual(twelve.slice(0, at));
      press(page, "Hire Counsel");
    }
    expect(counselNames()).toEqual(twelve);
    expect([...page.querySelectorAll(".leader-empty button")].map((one) => one.textContent)).toEqual(["Add Consensus Coordinator"]);
    // Each says what stays read-only: the project, not all the Counsel may keep.
    const counselCards = [...page.querySelectorAll('.leader-card[data-role="counsel"]')];
    expect(counselCards.map((one) => one.querySelector(".leader-badge")?.textContent)).toEqual(Array(12).fill("project read-only"));
    expect(counselCards.map((one) => one.querySelector(":scope > .leader-fields > .dialog-help")?.textContent)).toEqual(
      Array(12).fill("Private advisor; project stays read-only. Drafts to Chief wait for your approval."),
    );
    expect([...page.querySelectorAll(".dialog-help")].map((one) => one.textContent)).toContain(
      "Every project has one Chief of Staff and up to 12 optional Counsels (private advisors; project stays read-only; drafts to Chief wait for your approval).",
    );
    expect(page.textContent).not.toMatch(/read-only (advisor|counsel)/i);
    // Counsel on agy (stale/unusable models) must block submission until fixed.
    set(field(page, "Harness for Counsel 1"), "agy");
    for (const at of [2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]) set(field(page, `Harness for Counsel ${at}`), "pi");
    // The Coordinator is beside the twelve, not one of them.
    press(page, "Add Consensus Coordinator");
    expect(page.querySelector(".leader-empty")).toBeNull();
    set(field(page, "Harness for the Consensus Coordinator"), "pi");
    const startBtn = [...page.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent === "Start project")!;
    expect(startBtn.disabled).toBe(true);
    set(field(page, "Harness for Counsel 1"), "pi");
    expect(startBtn.disabled).toBe(false);

    // Image designer uses the same tier table, model picker, and multi-instance count as any other taking role.
    act(() => page.querySelector<HTMLButtonElement>("button[aria-label='Hire complex image designer']")!.click());
    set(field(page, "Harness for image designer 1"), "muse");
    const countBtns = page.querySelectorAll<HTMLButtonElement>('[aria-label="Instances for image designer 1"] .slot-count-btn');
    act(() => countBtns[1]!.click());
    expect(page.textContent).not.toMatch(/backup/i);

    press(page, "Start project");
    await act(async () => undefined);
    const started = calls.find((call) => call.call === "projectStart");
    expect(started?.members.filter((m) => m.role === "designer").map((m) => m.harness)).toEqual(["muse", "muse"]);
    expect(started && started.call === "projectStart" ? started.members.map((m) => [m.name, m.role, m.tier]) : null).toEqual([
      ["chief", "chief", null],
      ...twelve.map((name) => [name, "counsel", null]),
      ["coordinator", "counsel", null],
      ["d1", "designer", "complex"],
      ["d2", "designer", "complex"],
    ]);
  });
});

const byLabel = (page: HTMLElement, label: string) => {
  const button = page.querySelector<HTMLButtonElement>(`button[aria-label='${label}']`);
  if (!button) throw new Error(`no button ${label}`);
  act(() => button.click());
};
const instances = (page: HTMLElement, about: string, n: number) =>
  act(() => page.querySelectorAll<HTMLButtonElement>(`[aria-label="Instances for ${about}"] .slot-count-btn`)[n - 1]!.click());
async function opened() {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  await act(async () => root?.render(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />));
  set(field(page, "directory"), "/work/p");
  set(field(page, "Harness for the Chief"), "pi");
  return page;
}
async function startedTeam(page: HTMLElement) {
  for (const select of page.querySelectorAll<HTMLSelectElement>("select[aria-label^='Harness for']")) {
    if (select.value === "") set(select, "pi");
  }
  press(page, "Start project");
  await act(async () => undefined);
  const started = calls.find((call) => call.call === "projectStart");
  if (!started || started.call !== "projectStart") throw new Error("project did not start");
  for (const spec of started.members) expect(spec).not.toHaveProperty("backupOf");
  return started.members.map((m) => m.name);
}

describe("independent groups of members", () => {
  it("removes one instance and keeps the remaining Image designers configured", async () => {
    const page = await opened();
    byLabel(page, "Hire standard image designer");
    set(field(page, "Harness for image designer 1"), "codex");
    instances(page, "image designer 1", 3);
    byLabel(page, "Remove d2");
    expect([...page.querySelectorAll(".slot-card .member-name")].map((one) => one.textContent)).toEqual(["@d1", "@d2"]);
    expect(await startedTeam(page)).toEqual(["chief", "d1", "d2"]);
  });

  it("regenerates unique member names when a group is renamed", async () => {
    const page = await opened();
    byLabel(page, "Hire standard image designer");
    set(field(page, "Harness for image designer 1"), "codex");
    instances(page, "image designer 1", 2);
    byLabel(page, "Edit d1");
    set(field(page, "Name of image designer 1"), "art1");
    expect(await startedTeam(page)).toEqual(["chief", "art1", "art2"]);
  });

  it("keeps the second group distinct when an earlier group grows", async () => {
    const page = await opened();
    byLabel(page, "Hire standard image designer");
    set(field(page, "Harness for image designer 1"), "codex");
    byLabel(page, "Hire another standard image designer");
    set(field(page, "Harness for image designer 2"), "codex");
    instances(page, "image designer 2", 2);
    byLabel(page, "Edit d1");
    instances(page, "image designer 1", 3);
    expect(await startedTeam(page)).toEqual(["chief", "d1", "d2", "d3", "d4", "d5"]);
  });

  it("numbers each taking group by its role in the open editor", async () => {
    const page = await opened();
    byLabel(page, "Hire standard worker");
    byLabel(page, "Hire standard image designer");
    // Only the newly opened hire panel stays open.
    expect(page.querySelectorAll(".slot-open-row").length).toBe(1);
    expect(page.querySelector("[aria-label='Name of image designer 1']")).not.toBeNull();
    expect(page.querySelector("[aria-label='Name of worker 1']")).toBeNull();
    byLabel(page, "Edit w1");
    expect(page.querySelector("[aria-label='Name of worker 1']")).not.toBeNull();
    expect(page.querySelector("[aria-label='Name of image designer 1']")).toBeNull();
  });

  it("closes the open hire panel on another hire or the top-right × button without removing the draft", async () => {
    const page = await opened();
    byLabel(page, "Hire standard image designer");
    set(field(page, "Harness for image designer 1"), "codex");
    expect(page.querySelectorAll(".slot-open-row").length).toBe(1);

    byLabel(page, "Hire critical worker");
    expect(page.querySelectorAll(".slot-open-row").length).toBe(1);
    expect(page.querySelector("[aria-label='Name of image designer 1']")).toBeNull();
    expect(page.querySelector("[aria-label='Name of worker 1']")).not.toBeNull();
    set(field(page, "Harness for worker 1"), "pi");

    // Top-right × closes the editor while keeping both drafted cards intact.
    byLabel(page, "Close critical worker panel");
    expect(page.querySelectorAll(".slot-open-row").length).toBe(0);
    expect([...page.querySelectorAll(".slot-card .member-name")].map((one) => one.textContent)).toEqual(["@w1", "@d1"]);

    byLabel(page, "Edit w1");
    expect(page.querySelectorAll(".slot-open-row")).toHaveLength(1);
    byLabel(page, "Close critical worker panel");
    expect(await startedTeam(page)).toEqual(["chief", "d1", "w1"]);
  });
});

describe("the folder picker over the New project form (B2)", () => {
  it("never starts the project from Go or Enter in the picker", async () => {
    const browsing: Bridge = {
      onEvent: () => () => undefined,
      request: async (request) => {
        if (request.op === "fsRoots") return { kind: "fsRoots", home: "/home/a", path_sep: "/", roots: [] };
        if (request.op === "fsList") return { kind: "fsList", path: request.path, parent: null, entries: [], next_cursor: null, error: null };
        return bridge.request(request);
      },
    };
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    const host = { hostId: "h", bootId: "b", os: "linux", arch: "x86_64", hostname: "box", homeDir: "/home/a", pathSep: "/", capabilities: [] };
    await act(async () => root?.render(<NewProjectDialog bridge={browsing} host={host} isRemote onStarted={() => undefined} onClose={() => undefined} />));
    set(field(page, "directory"), "/work/p");
    set(field(page, "Harness for the Chief"), "pi");
    press(page, "Browse host…");
    await act(async () => undefined);
    const picker = page.querySelector<HTMLInputElement>("[aria-label='Remote folder path']");
    expect(picker).not.toBeNull();
    // The picker's form is not inside the project's form.
    expect(picker?.closest("form")?.parentElement?.closest("form")).toBeNull();
    press(page, "Go");
    await act(async () => undefined);
    act(() => picker?.closest("form")?.requestSubmit());
    await act(async () => undefined);
    expect(calls.some((call) => call.call === "projectStart")).toBe(false);
  });
});

const options = (page: HTMLElement, label: string) => [...field(page, label).querySelectorAll("option")].map((one) => one.textContent);
const said = (page: HTMLElement) => [...page.querySelectorAll("[role=status]")].map((one) => one.textContent);

describe("the New project form and each harness's models", () => {
  it("reads every installed harness as it opens, and sends a model picked from the list with its effort and its read", async () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />));
    // Each installed harness, read side by side; one not found is not read.
    expect(calls.filter((call) => call.call === "models").map((call) => call.call === "models" && [call.harness, call.refresh])).toEqual([
      ["pi", false],
      ["agy", false],
      ["codex", false],
      ["muse", false],
      ["grok", false],
    ]);
    set(field(page, "directory"), "/work/p");
    // No field for the harness's own arguments.
    expect(page.querySelector("textarea")).toBeNull();
    set(field(page, "Harness for the Chief"), "pi");
    // The harness's own default, at its own default effort; contributor models said so.
    expect((field(page, "Model for the Chief") as HTMLSelectElement).value).toBe("openai/gpt-5.6-luna");
    expect(options(page, "Model for the Chief")).toEqual([
      "gpt-5.6-luna (GPT-5.6 Luna) [openai] · default",
      "spark-contributor (Spark) [meta] · contributor",
      "fable (Fable) [anthropic]",
    ]);
    expect((field(page, "Effort for the Chief") as HTMLSelectElement).value).toBe("low");
    expect(options(page, "Effort for the Chief")).toEqual(["the harness's own", "off", "low · its default", "high"]);
    // Another model: its own default effort, none here.
    set(field(page, "Model for the Chief"), "anthropic/fable");
    expect((field(page, "Effort for the Chief") as HTMLSelectElement).value).toBe("");
    set(field(page, "Effort for the Chief"), "high");
    // A contributor model is warned of.
    set(field(page, "Model for the Chief"), "meta/spark-contributor");
    expect(page.textContent).toContain("Contributor model: Meta may train on what it sees");
    expect((field(page, "Effort for the Chief") as HTMLSelectElement).disabled).toBe(true);
    set(field(page, "Model for the Chief"), "anthropic/fable");
    set(field(page, "Effort for the Chief"), "high");
    press(page, "Start project");
    await act(async () => undefined);
    const started = calls.find((call) => call.call === "projectStart");
    expect(started && started.call === "projectStart" ? started.members[0] : null).toMatchObject({ harness: "pi", model: "anthropic/fable", effort: "high", read: "r.1", args: [] });
  });

  it("says why a harness's models could not be read, and reads one again on Refresh", async () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />));
    set(field(page, "Harness for the Chief"), "agy");
    expect(said(page)).toContain("Antigravity's models could not be read: agy models: Please sign in to view available models.");
    // No model can be picked, so the form is not sent.
    expect((field(page, "Model for the Chief") as HTMLSelectElement).validity.valueMissing).toBe(true);
    set(field(page, "Harness for the Chief"), "pi");
    await act(async () => press(page, "Refresh"));
    await act(async () => undefined);
    expect(calls.filter((call) => call.call === "models").map((call) => call.call === "models" && [call.harness, call.refresh])).toEqual([
      ["pi", false],
      ["agy", false],
      ["codex", false],
      ["muse", false],
      ["grok", false],
      ["pi", true],
    ]);
  });
});

describe("Project settings and a member's model", () => {
  const member = (over: Partial<MemberView>): MemberView => ({ name: "w1", role: "worker", harness: "pi", model: null, effort: null, modelName: null, args: [], paneId: null, running: false, status: null, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" }, terminals: [], tier: "standard", ...over });
  const board = (members: MemberView[]): BoardView => ({ project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false }, members, tasks: [], unreadForYou: 0, defaultTeamDiffering: [], change: 0 });

  it("keeps a member on the harness's own model as it is, and sends it so", async () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<ProjectSettingsDialog bridge={bridge} board={board([member({})])} onChanged={() => undefined} onClose={() => undefined} />));
    await act(async () => press(page, "Edit"));
    await act(async () => undefined);
    const model = field(page, "Model for w1") as HTMLSelectElement;
    // Not given the list's default behind the person's back: its own stays, and may be saved.
    expect(model.value).toBe("");
    expect(model.options[0]?.textContent).toBe("the harness's own (none named)");
    expect(model.validity.valueMissing).toBe(false);
    set(field(page, "Tier of w1"), "complex");
    await act(async () => press(page, "Save"));
    const changed = calls.find((call) => call.call === "memberChange");
    expect(changed).toMatchObject({ call: "memberChange", name: "w1", harness: "pi", model: null, effort: null });
  });

  it("shows a member's own model chosen in the list, at its effort", async () => {
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () => root?.render(<ProjectSettingsDialog bridge={bridge} board={board([member({ model: "anthropic/fable", modelName: "anthropic/fable", effort: "high" })])} onChanged={() => undefined} onClose={() => undefined} />));
    await act(async () => press(page, "Edit"));
    await act(async () => undefined);
    expect((field(page, "Model for w1") as HTMLSelectElement).value).toBe("anthropic/fable");
    expect((field(page, "Effort for w1") as HTMLSelectElement).value).toBe("high");
    byLabel(page, "Close panel");
    expect(page.querySelector(".slot-open-row")).toBeNull();
  });
});

describe("optional Session ID on New Project", () => {
  const WITH_SESSION_ID = [
    { id: "claude", displayName: "Claude Code", sample: "0d6f4f3e-1111-4222-8333-444455556666" },
    { id: "codex", displayName: "Codex", sample: "019bca11-1234-7abc-8000-0123456789ab" },
    { id: "agy", displayName: "Antigravity", sample: "11111111-2222-4333-8444-555555555555" },
    { id: "pi", displayName: "Pi", sample: "pi.session_1-ok" },
    { id: "devin", displayName: "Devin", sample: "devin_session-42" },
    { id: "muse", displayName: "Muse Code", sample: "019bca22-aaaa-7bbb-8ccc-dddddddddddd" },
  ] as const;
  /** A session of its own begun outside ConsensFlow cannot be continued. */
  const GROK = { id: "grok", displayName: "Grok Build" } as const;

  function makeHarnessHost(onStart?: (call: Extract<BoardCall, { call: "projectStart" }>) => HostResponse) {
    const recorded: BoardCall[] = [];
    const harnessBridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (request): Promise<HostResponse> => {
        if (request.op !== "board") return { kind: "ok" };
        recorded.push(request.call);
        if (request.call.call === "ruleSetsList") {
          return { kind: "board", reply: ruleSetsReply(OFFERED_SETS) };
        }
        if (request.call.call === "harnesses") {
          return {
            kind: "board",
            reply: {
              reply: "harnesses",
              harnesses: [...WITH_SESSION_ID, GROK].map((h) => ({ id: h.id, displayName: h.displayName, installed: true, supportsMcp: true, canGenerateImages: ["codex", "agy", "muse", "grok"].includes(h.id), canGenerateVideos: ["muse", "grok"].includes(h.id) })),
            },
          };
        }
        if (request.call.call === "models") {
          return {
            kind: "board",
            reply: {
              reply: "models",
              harness: request.call.harness,
              listing: {
                models: [{ id: `${request.call.harness}-default`, label: "Default", efforts: [], markedDefault: true }],
                readAt: 1,
                freshness: { state: "fresh" },
                how: "test",
              },
              read: `r.${request.call.harness}`,
            },
          };
        }
        if (request.call.call === "projectStart" && onStart) {
          return onStart(request.call);
        }
        return { kind: "error", code: "refused", message: "refused in test" };
      },
    };
    return { recorded, harnessBridge };
  }

  const hostNamed = (hostId: string) => ({
    hostId,
    bootId: "boot-1",
    os: "macos",
    arch: "aarch64",
    hostname: hostId,
    homeDir: "/Users/me",
    pathSep: "/",
    capabilities: ["update-readiness", "member-mcp"],
  });

  const blur = (el: HTMLElement) => {
    act(() => {
      el.dispatchEvent(new FocusEvent("blur", { bubbles: false }));
      el.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
    });
  };

  it("shows optional Session ID for every harness but Grok Build on Chief and multiple Counsels, never on workers or with a Fork toggle", async () => {
    const { recorded, harnessBridge } = makeHarnessHost();
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () =>
      root?.render(
        <NewProjectDialog
          bridge={harnessBridge}
          host={hostNamed("host-a")}
          onStarted={() => undefined}
          onClose={() => undefined}
        />,
      ),
    );
    set(field(page, "directory"), "/work/p");

    // Disabled until a harness is picked; no Fork toggle or wizard controls.
    const chiefSession = () => field(page, "Session ID for the Chief") as HTMLInputElement;
    expect(chiefSession().disabled).toBe(true);
    expect(page.querySelector('input[type="checkbox"]')).toBeNull();
    expect(page.textContent).not.toMatch(/\bfork\b/i);
    expect(page.querySelector(".session-id-hint")?.textContent).toMatch(/pre-CF4 history/i);

    // Each of the 6 harnesses that continue a session enables Session ID and resets it when switching to the next harness.
    for (const h of WITH_SESSION_ID) {
      set(field(page, "Harness for the Chief"), h.id);
      expect(chiefSession().disabled, h.id).toBe(false);
      expect(chiefSession().value, `reset on switch to ${h.id}`).toBe("");
      set(chiefSession(), `  ${h.sample}  `);
      expect(chiefSession().value).toBe(`  ${h.sample}  `);
    }

    // Grok Build shows no field, and the ID typed for the harness before it is gone.
    set(field(page, "Harness for the Chief"), GROK.id);
    expect(page.querySelector(".session-id-field")).toBeNull();
    set(field(page, "Harness for the Chief"), "muse");
    expect(chiefSession().value).toBe("");
    set(chiefSession(), "  019bca22-aaaa-7bbb-8ccc-dddddddddddd  ");

    // Add two Counsels independently (Muse on Chief, blank whitespace on Counsel 1, Pi on Counsel 2).
    press(page, "Hire Counsel");
    press(page, "Hire Counsel");
    set(field(page, "Harness for Counsel 1"), "codex");
    set(field(page, "Session ID for Counsel 1"), "   ");
    set(field(page, "Harness for Counsel 2"), "pi");
    set(field(page, "Session ID for Counsel 2"), "  pi.session_1-ok  ");

    // Team slot (worker) NEVER shows a Session ID field.
    byLabel(page, "Hire complex worker");
    expect(page.querySelector('[aria-label="Session ID for worker 1"]')).toBeNull();
    set(field(page, "Harness for worker 1"), "claude");
    expect(page.querySelector('[aria-label="Session ID for worker 1"]')).toBeNull();

    // Submit emits trimmed sessions for filled Chief & Counsel 2 and omits blank Counsel 1.
    press(page, "Start project");
    await act(async () => undefined);
    const started = recorded.find((c) => c.call === "projectStart");
    expect(started && started.call === "projectStart" ? started.sessions : null).toEqual([
      { member: "chief", sessionId: "019bca22-aaaa-7bbb-8ccc-dddddddddddd" },
      { member: "counsel2", sessionId: "pi.session_1-ok" },
    ]);
  });

  it("omits ProjectStart.sessions when all Session IDs are blank or whitespace", async () => {
    const { recorded, harnessBridge } = makeHarnessHost();
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () =>
      root?.render(<NewProjectDialog bridge={harnessBridge} onStarted={() => undefined} onClose={() => undefined} />),
    );
    set(field(page, "directory"), "/work/p");
    set(field(page, "Harness for the Chief"), "claude");
    set(field(page, "Session ID for the Chief"), "   ");
    press(page, "Hire Counsel");
    set(field(page, "Harness for Counsel"), "devin");
    press(page, "Start project");
    await act(async () => undefined);
    const started = recorded.find((c) => c.call === "projectStart");
    expect(started?.call).toBe("projectStart");
    expect(started && "sessions" in started).toBe(false);
  });

  it("resets Session IDs on Counsel removal and host switch, and preserves them across a same-host reconnect", async () => {
    const { harnessBridge } = makeHarnessHost();
    const hostA = hostNamed("host-a");
    const hostB = hostNamed("host-b");
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () =>
      root?.render(<NewProjectDialog bridge={harnessBridge} host={hostA} onStarted={() => undefined} onClose={() => undefined} />),
    );
    set(field(page, "Harness for the Chief"), "muse");
    set(field(page, "Session ID for the Chief"), "019bca22-aaaa-7bbb-8ccc-dddddddddddd");
    press(page, "Hire Counsel");
    press(page, "Hire Counsel");
    set(field(page, "Harness for Counsel 1"), "claude");
    set(field(page, "Session ID for Counsel 1"), "0d6f4f3e-1111-4222-8333-444455556666");
    set(field(page, "Harness for Counsel 2"), "devin");
    set(field(page, "Session ID for Counsel 2"), "devin_session-42");

    // Removing Counsel 1 drops its Session ID while Chief and remaining Counsel keep theirs; re-hiring starts blank.
    byLabel(page, "Remove Counsel 1");
    expect((field(page, "Session ID for the Chief") as HTMLInputElement).value).toBe("019bca22-aaaa-7bbb-8ccc-dddddddddddd");
    expect((field(page, "Session ID for Counsel") as HTMLInputElement).value).toBe("devin_session-42");
    press(page, "Hire Counsel");
    expect((field(page, "Session ID for Counsel 2") as HTMLInputElement).value).toBe("");

    // Brief disconnect and reconnect to the SAME host preserves Session IDs.
    await act(async () =>
      root?.render(<NewProjectDialog bridge={harnessBridge} host={undefined} onStarted={() => undefined} onClose={() => undefined} />),
    );
    await act(async () =>
      root?.render(<NewProjectDialog bridge={harnessBridge} host={hostA} onStarted={() => undefined} onClose={() => undefined} />),
    );
    expect((field(page, "Session ID for the Chief") as HTMLInputElement).value).toBe("019bca22-aaaa-7bbb-8ccc-dddddddddddd");
    expect((field(page, "Session ID for Counsel 1") as HTMLInputElement).value).toBe("devin_session-42");

    // Switching to a DIFFERENT host resets every seat's Session ID.
    await act(async () =>
      root?.render(<NewProjectDialog bridge={harnessBridge} host={hostB} onStarted={() => undefined} onClose={() => undefined} />),
    );
    expect((field(page, "Session ID for the Chief") as HTMLInputElement).value).toBe("");
    expect((field(page, "Session ID for Counsel 1") as HTMLInputElement).value).toBe("");
  });

  it("defers syntax feedback until blur/submit and surfaces host validation refusals cleanly without clearing the form", async () => {
    const { recorded, harnessBridge } = makeHarnessHost(() => ({
      kind: "error",
      code: "refused",
      message: "chief: Muse session 019bca22-aaaa-7bbb-8ccc-dddddddddddd belongs to /work/other, not /work/p",
    }));
    let closed = false;
    const page = document.createElement("div");
    document.body.append(page);
    root = createRoot(page);
    await act(async () =>
      root?.render(<NewProjectDialog bridge={harnessBridge} onStarted={() => undefined} onClose={() => (closed = true)} />),
    );
    set(field(page, "directory"), "/work/p");
    set(field(page, "name"), "My App");
    set(field(page, "Harness for the Chief"), "muse");
    press(page, "Hire Counsel");
    set(field(page, "Harness for Counsel"), "pi");

    // Typing an invalid UUID does not show an error until blur or submit.
    const chiefInput = field(page, "Session ID for the Chief") as HTMLInputElement;
    set(chiefInput, "not-a-uuid");
    expect(chiefInput.getAttribute("aria-invalid")).toBe("false");
    expect(page.querySelector(".session-id-error")).toBeNull();

    // Blurring reveals the syntax error inline; submit is blocked without sending projectStart.
    blur(chiefInput);
    expect(chiefInput.getAttribute("aria-invalid")).toBe("true");
    expect(page.querySelector(".session-id-error")?.textContent).toMatch(/hyphenated UUID/i);
    press(page, "Start project");
    await act(async () => undefined);
    expect(recorded.some((c) => c.call === "projectStart")).toBe(false);

    // Fixing the UUID clears the syntax error immediately; Pi rejects .jsonl filename on submit.
    set(chiefInput, "019bca22-aaaa-7bbb-8ccc-dddddddddddd");
    expect(chiefInput.getAttribute("aria-invalid")).toBe("false");
    const counselInput = field(page, "Session ID for Counsel") as HTMLInputElement;
    set(counselInput, "bad.jsonl");
    press(page, "Start project");
    await act(async () => undefined);
    expect(recorded.some((c) => c.call === "projectStart")).toBe(false);
    expect(counselInput.getAttribute("aria-invalid")).toBe("true");
    expect(page.querySelector(".session-id-error")?.textContent).toMatch(/\.jsonl/i);

    // Fixing Counsel allows submit; host refusal renders cleanly in place without clearing form or seats.
    set(counselInput, "valid-pi-session");
    press(page, "Start project");
    await act(async () => undefined);
    expect(recorded.filter((c) => c.call === "projectStart")).toHaveLength(1);
    expect(closed).toBe(false);
    expect(page.querySelector(".dialog-refusal")?.textContent).toBe(
      "chief: Muse session 019bca22-aaaa-7bbb-8ccc-dddddddddddd belongs to /work/other, not /work/p",
    );
    expect((field(page, "directory") as HTMLInputElement).value).toBe("/work/p");
    expect((field(page, "name") as HTMLInputElement).value).toBe("My App");
    expect((field(page, "Session ID for the Chief") as HTMLInputElement).value).toBe("019bca22-aaaa-7bbb-8ccc-dddddddddddd");
    expect((field(page, "Session ID for Counsel") as HTMLInputElement).value).toBe("valid-pi-session");
  });
});

