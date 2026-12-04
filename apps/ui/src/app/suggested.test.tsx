// @vitest-environment jsdom
// The suggested team fills a team's empty slots only, at models and efforts a fresh read
// lists; a model or effort not listed is skipped and said. The person still saves it.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { ModelChoice } from "../bindings/ModelChoice";
import type { SuggestedTeam } from "../bindings/SuggestedTeam";
import type { Bridge } from "../host/bridge";
import type { ModelRead } from "./models";
import { NewProjectDialog, ProjectSettingsDialog } from "./ProjectDialogs";
import { fillSuggested } from "./suggested";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

// As it is shipped (crates/cf-host/src/suggested-team.json).
const TEAM: SuggestedTeam = {
  about: "The team ConsensFlow itself is built with.",
  members: [
    { harness: "claude", model: "claude-opus-5-5", effort: "medium", tier: "critical", roles: ["worker"], designer: false },
    { harness: "claude", model: "claude-sonnet-5-5", effort: "medium", tier: "complex", roles: ["worker"], designer: false },
    { harness: "claude", model: "claude-opus-5-5", effort: "xhigh", tier: "standard", roles: ["frontend"], designer: false },
    { harness: "claude", model: "claude-fable-5-2", effort: "high", tier: "critical", roles: ["architect", "advisor", "reviewer"], designer: false },
    { harness: "codex", model: "gpt-6.2-astra", effort: "xhigh", tier: "complex", roles: ["reviewer"], designer: false },
    { harness: "codex", model: "gpt-6.2-astra", effort: "xhigh", tier: "standard", roles: ["researcher", "reviewer", "tester"], designer: false },
    { harness: "codex", model: null, effort: null, tier: null, roles: ["designer"], designer: true },
  ],
};
const model = (id: string, efforts: string[]): ModelChoice => ({ id, label: id, efforts, markedDefault: false });
// Claude lists no fable 5.2, and its sonnet takes no medium effort.
const CLAUDE = [model("claude-opus-5-5", ["low", "medium", "high", "xhigh", "max"]), model("claude-sonnet-5-5", ["low", "high"]), model("claude-fable-5-1", ["low", "high"])];
const CODEX = [model("gpt-6.2-astra", ["low", "medium", "high", "xhigh"])];
const listing = (models: ModelChoice[]) => ({ models, readAt: 1, freshness: { state: "fresh" as const }, how: "" });
const READS: Record<string, ModelRead> = {
  claude: { state: "read", listing: listing(CLAUDE), read: "r.claude" },
  codex: { state: "read", listing: listing(CODEX), read: "r.codex" },
};

describe("filling the suggested team into empty slots", () => {
  it("fills only empty slots, at models and efforts the reads list, and says what it skipped", () => {
    const { fills, said } = fillSuggested(TEAM, [{ role: "reviewer", tier: "complex" }, { role: "tester", tier: "standard" }], ["w1", "r1", "t1"], ["claude", "codex"], READS);
    expect(fills).toEqual([
      { name: "w2", roles: ["worker"], tier: "critical", harness: "claude", model: "claude-opus-5-5", effort: "medium", read: "r.claude" },
      { name: "fe1", roles: ["frontend"], tier: "standard", harness: "claude", model: "claude-opus-5-5", effort: "xhigh", read: "r.claude" },
      { name: "rs1", roles: ["researcher", "reviewer"], tier: "standard", harness: "codex", model: "gpt-6.2-astra", effort: "xhigh", read: "r.codex" },
      { name: "d1", roles: ["designer"], tier: null, harness: "codex", model: null, effort: null, read: null },
    ]);
    expect(said).toEqual([
      "The complex worker is skipped: claude-sonnet-5-5 does not list the effort medium now.",
      "The critical architect, advisor and reviewer is skipped: Claude Code does not list claude-fable-5-2 now.",
      "Held slots are left as they are: complex reviewer, standard tester.",
    ]);
  });

  it("skips a harness not found here, or whose models are not read fresh, and says so", () => {
    const stale: Record<string, ModelRead> = { claude: { state: "read", listing: { ...listing([]), freshness: { state: "stale", why: "signed out" } }, read: null } };
    const { fills, said } = fillSuggested({ ...TEAM, members: TEAM.members.filter((one) => one.roles[0] === "frontend" || one.designer) }, [], [], ["claude"], stale);
    expect(fills).toEqual([]);
    expect(said).toEqual(["The standard frontend designer is skipped: Claude Code's models are not read fresh.", "The image designer is skipped: Codex is not found here."]);
  });
});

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
            { id: "claude", displayName: "Claude Code", installed: true, canGenerateImages: false, supportsMcp: true },
            { id: "codex", displayName: "Codex", installed: true, canGenerateImages: true, supportsMcp: true },
          ],
        },
      };
    }
    if (call.call === "models") {
      const read = READS[call.harness];
      return { kind: "board", reply: { reply: "models", harness: call.harness, listing: read?.state === "read" ? read.listing : listing([]), read: read?.state === "read" ? read.read : null } };
    }
    if (call.call === "suggestedTeam") {
      return { kind: "board", reply: { reply: "suggestedTeam", team: TEAM } };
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
const press = async (page: HTMLElement, label: string) => {
  const found = page.querySelector<HTMLButtonElement>(`button[aria-label='${label}']`) ?? [...page.querySelectorAll("button")].find((one) => one.textContent === label);
  if (!found) throw new Error(`no button ${label}`);
  await act(async () => found.click());
  await act(async () => undefined);
};
const set = (el: HTMLInputElement | HTMLSelectElement, value: string) => {
  const proto = el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  act(() => {
    Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(el, value);
    el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
};
const words = (el: Element | null) => (el?.textContent ?? "").replace(/\s+/g, " ").trim();
const cell = (page: HTMLElement, slot: string) => page.querySelector(`td[aria-label='the ${slot} slot']`);

describe("Suggest a team", () => {
  it("in New project, adds the suggested members to the empty slots, and they are started with the project", async () => {
    const page = await drawn(<NewProjectDialog bridge={bridge} onStarted={() => undefined} onClose={() => undefined} />);
    set(page.querySelector<HTMLInputElement>("input[name='directory']")!, "/work/p");
    set(page.querySelector<HTMLSelectElement>("select[aria-label='Harness for the Chief']")!, "claude");
    await press(page, "Suggest a team");
    expect(words(page)).toContain("The team ConsensFlow itself is built with.");
    expect(words(page)).toContain("The critical architect, advisor and reviewer is skipped: Claude Code does not list claude-fable-5-2 now.");
    expect(words(cell(page, "standard tester"))).toContain("@rs1");
    expect(words(cell(page, "image designer"))).toContain("@d1");
    // Nothing is sent until the person starts it.
    expect(calls.filter((call) => call.call === "projectStart")).toEqual([]);
    await press(page, "Start project");
    const started = calls.find((call) => call.call === "projectStart");
    expect(started && started.call === "projectStart" ? started.members.map((one) => [one.name, one.role, one.tier, one.roles, one.harness, one.model, one.effort]) : null).toEqual([
      ["chief", "chief", null, [], "claude", "claude-opus-5-5", null],
      ["w1", "worker", "critical", [], "claude", "claude-opus-5-5", "medium"],
      ["fe1", "frontend", "standard", [], "claude", "claude-opus-5-5", "xhigh"],
      ["r1", "reviewer", "complex", [], "codex", "gpt-6.2-astra", "xhigh"],
      ["rs1", "researcher", "standard", ["researcher", "reviewer", "tester"], "codex", "gpt-6.2-astra", "xhigh"],
      ["d1", "designer", null, [], "codex", null, null],
    ]);
  });

  it("in Project settings, leaves the held slots as they are, and adds the rest when the person saves it", async () => {
    const member = (name: string, over: Partial<MemberView>): MemberView => ({ name, role: "worker", harness: "codex", model: "gpt-6.2-astra", effort: "high", modelName: null, args: [], paneId: null, running: false, status: null, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, note: null, ownHands: false, tier: "standard", roles: [over.role ?? "worker"], backupOf: null, terminals: [], ...over });
    const board: BoardView = {
      project: { slug: "p", name: "P", dir: "/work/p", description: null, paused: false },
      members: [member("w1", {}), member("r1", { role: "reviewer", tier: "complex" }), member("t1", { role: "tester" })],
      tasks: [],
      unreadForYou: 0,
      change: 0,
    };
    const page = await drawn(<ProjectSettingsDialog bridge={bridge} board={board} onChanged={() => undefined} onClose={() => undefined} />);
    await press(page, "Suggest a team");
    expect(words(page)).toContain("Held slots are left as they are: complex reviewer, standard tester.");
    expect(words(cell(page, "standard researcher"))).toContain("@rs1");
    expect(words(cell(page, "standard tester"))).not.toContain("@rs1");
    expect(words(cell(page, "complex reviewer"))).not.toContain("@r2");
    expect(calls.filter((call) => call.call === "memberAdd")).toEqual([]);
    await press(page, "Save the suggested team");
    expect(calls.filter((call) => call.call === "memberAdd" || call.call === "memberRole")).toEqual([
      { call: "memberAdd", name: "w2", role: "worker", tier: "critical", harness: "claude", model: "claude-opus-5-5", effort: "medium", read: "r.claude", args: [] },
      { call: "memberAdd", name: "fe1", role: "frontend", tier: "standard", harness: "claude", model: "claude-opus-5-5", effort: "xhigh", read: "r.claude", args: [] },
      { call: "memberAdd", name: "rs1", role: "researcher", tier: "standard", harness: "codex", model: "gpt-6.2-astra", effort: "xhigh", read: "r.codex", args: [] },
      { call: "memberRole", name: "rs1", role: "reviewer", add: true },
      { call: "memberAdd", name: "d1", role: "designer", tier: null, harness: "codex", model: null, effort: null, read: null, args: [] },
    ]);
  });
});
