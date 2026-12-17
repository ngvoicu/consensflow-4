// @vitest-environment jsdom
// Settings (the gear, GR-08/GR-09): reachable with no project open, keyed by machine and
// connection, says which host it edits, and holds Global rules (ten blocks, one editor,
// one Save of what changed) beside Specs defaults.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { AppSpecs } from "../bindings/AppSpecs";
import type { BoardCall } from "../bindings/BoardCall";
import type { GlobalRules } from "../bindings/GlobalRules";
import type { GlobalRulesView } from "../bindings/GlobalRulesView";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { RoleRulesArchive } from "../bindings/RoleRulesArchive";
import type { Bridge } from "../host/bridge";
import type { HostIdentityInfo, Link, LinkState } from "../host/link";
import type { MachineProfile, MachinesApi, MachinesState } from "../host/machines";
import { App } from "./App";
import { formatLocalTime } from "./boardMessages";
import { AppSettingsDialog } from "./dialogs/AppSettingsDialog";
import {
  builtInByKey,
  normalizeRules,
  noRules,
  RECOMMENDED_RULES,
  recommendedDiff,
  recommendedDrafts,
  RULE_ENTRIES,
  rulesByKey,
  rulesSetCall,
  utf8Bytes,
} from "./globalRules";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};
window.matchMedia ??= (() =>
  ({
    matches: false,
    media: "",
    onchange: null,
    addListener: () => undefined,
    removeListener: () => undefined,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
    dispatchEvent: () => false,
  }) as MediaQueryList);
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

async function mount(element: React.ReactElement): Promise<HTMLElement> {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  await show(element);
  return page;
}

async function show(element: React.ReactElement): Promise<void> {
  await act(async () => {
    root?.render(element);
  });
  // The dialog's first reads (rules, specs) answer a turn later.
  await act(async () => {
    await Promise.resolve();
  });
}

const hostWith = (...capabilities: string[]): HostIdentityInfo => ({
  hostId: "h1",
  bootId: "b1",
  os: "macos",
  arch: "aarch64",
  hostname: "mac",
  homeDir: "/Users/demo",
  pathSep: "/",
  capabilities,
});
const NEW_HOST = hostWith("fs-browse", "global-rules");
const OLD_HOST = hostWith("fs-browse");

/** The host's own words for what it refuses of the Architect / Advisor rules (`cf-engine`). */
const CONFLICT_EDIT_REFUSED =
  "existing `architect` and legacy `advisor` global rules conflict on this host; resolve the conflict first before editing or clearing `architect` rules";
const CONFLICT_STALE = "the Architect / Advisor global rules conflict changed since it was read; reload Global Rules and try again";
const CONFLICT_NONE = "no unresolved Architect / Advisor global rules conflict exists";
/** When the host of these tests resolves a conflict. */
const RESOLVED_AT = Date.UTC(2026, 11, 17, 9, 30);

/**
 * A host that keeps global rules as the real one does (a patch on what it holds, empty blocks
 * left out) and specs defaults as the real one does (all three settings at each save). It can
 * be slow to answer a call (`hold`), refuse one (`refuseNext`), and be changed by another
 * client meanwhile (`specs`, `put`). Given `builtIn`, it tells its own built-in instructions with
 * the rules, at a read and at a save, as a host that has them does; without, it leaves them out.
 *
 * What it holds may name `advisor`, as a ledger from before the roles were one does. It tells
 * the Architect / Advisor rules as the real host does: under `architect` alone, an Advisor text
 * kept alone with its origin, and two that differ as a conflict with neither among the rules.
 * While they conflict it refuses a save that names `architect`, whole; it resolves the pair it
 * is given the token of, keeps both originals from then on, and refuses any other.
 */
function rulesHost(
  start: GlobalRules,
  opts: { blockMaxBytes?: number; notified?: string[]; refuseReads?: number; builtIn?: GlobalRules; archive?: RoleRulesArchive } = {},
) {
  const calls: BoardCall[] = [];
  let rules = start;
  let archive = opts.archive ?? null;
  const blockMaxBytes = opts.blockMaxBytes ?? 2500;
  const kept = (role: "architect" | "advisor") => rules.roles.find((one) => one.role === role)?.text;
  const others = () => rules.roles.filter((one) => one.role !== "architect" && one.role !== "advisor");
  /** Stands for one pair of texts, and holds no part of either. */
  const tokenOf = (architect: string, advisor: string) =>
    `pair-${[...`${architect.length}:${architect}:${advisor}`].reduce((sum, char) => (sum * 31 + (char.codePointAt(0) ?? 0)) >>> 0, 7).toString(16)}`;
  const view = (): GlobalRulesView => {
    const [architect, advisor] = [kept("architect"), kept("advisor")];
    const conflict = architect !== undefined && advisor !== undefined && architect !== advisor;
    const one = conflict ? undefined : (architect ?? advisor);
    return {
      rules: { all: rules.all, roles: [...others(), ...(one === undefined ? [] : [{ role: "architect" as const, text: one }])] },
      blockMaxBytes,
      ...(opts.builtIn ? { builtIn: opts.builtIn } : {}),
      ...(architect === undefined && advisor !== undefined ? { architectOrigin: "advisor" as const } : {}),
      ...(conflict
        ? { architectConflict: { architect, architectBytes: utf8Bytes(architect), advisor, advisorBytes: utf8Bytes(advisor), token: tokenOf(architect, advisor) } }
        : {}),
      ...(archive ? { architectArchive: archive } : {}),
    };
  };
  const refused = (message: string): HostResponse => ({ kind: "error", code: "refused", message });
  const told = (): HostResponse => ({ kind: "board", reply: { reply: "globalRules", settings: view(), ...(opts.notified ? { notified: opts.notified } : {}) } });
  let specs: AppSpecs = { on: false, folder: null, variant: null };
  let refuseReads = opts.refuseReads ?? 0;
  const held = new Map<BoardCall["call"], Promise<void>>();
  const refusals = new Map<BoardCall["call"], string>();
  const specsAnswer = (): HostResponse => ({
    kind: "board",
    reply: {
      reply: "specsSettings",
      settings: { app: specs, applied: { on: specs.on, folder: specs.folder ?? ".specs", variant: specs.variant ?? "core" }, specmint: { version: "3.0.1", variants: [] } },
    },
  });
  const request = async (req: HostRequest): Promise<HostResponse> => {
    if (req.op !== "board") return { kind: "ok" };
    const call = req.call;
    calls.push(call);
    // Sent, and neither applied nor answered while the host is held.
    const gate = held.get(call.call);
    if (gate) await gate;
    const why = refusals.get(call.call);
    if (why !== undefined) {
      refusals.delete(call.call);
      return { kind: "error", code: "refused", message: why };
    }
    if (call.call === "globalRulesGet") {
      if (refuseReads > 0) {
        refuseReads -= 1;
        return { kind: "error", code: "refused", message: "global rules are not wired on this host yet" };
      }
      return { kind: "board", reply: { reply: "globalRules", settings: view() } };
    }
    if (call.call === "globalRulesSet") {
      const namesArchitect = (call.roles ?? []).some((one) => one.role === "architect");
      if (namesArchitect && view().architectConflict) return refused(CONFLICT_EDIT_REFUSED);
      const roles = new Map(rules.roles.map((one) => [one.role, one.text]));
      for (const one of call.roles ?? []) roles.set(one.role, one.text);
      // The Architect / Advisor block saved by its own name: an Advisor text kept apart goes with it.
      if (namesArchitect) roles.delete("advisor");
      rules = { all: call.all ?? rules.all, roles: [...roles].filter(([, text]) => text !== "").map(([role, text]) => ({ role, text })) };
      return told();
    }
    if (call.call === "globalRulesResolve") {
      const conflict = view().architectConflict;
      if (!conflict) return refused(CONFLICT_NONE);
      if (call.expected_token !== conflict.token) return refused(CONFLICT_STALE);
      const choice = call.choice;
      if (choice.kind === "replace" && utf8Bytes(normalizeRules(choice.text)) > blockMaxBytes) {
        return refused(`Rules for architect: the block is over ${blockMaxBytes} bytes`);
      }
      const next = { keepArchitect: conflict.architect, keepAdvisor: conflict.advisor, replace: choice.kind === "replace" ? normalizeRules(choice.text) : "", clear: "" }[choice.kind];
      archive = { resolvedAtMs: RESOLVED_AT, architect: conflict.architect, advisor: conflict.advisor };
      rules = { all: rules.all, roles: [...others(), ...(next === "" ? [] : [{ role: "architect" as const, text: next }])] };
      return told();
    }
    if (call.call === "specsGet") return specsAnswer();
    if (call.call === "specsSet") {
      specs = { on: call.on, folder: call.folder ?? null, variant: call.variant ?? null };
      return specsAnswer();
    }
    if (call.call === "projectList") return { kind: "board", reply: { reply: "projects", projects: [] } };
    return { kind: "ok" };
  };
  const bridge: Bridge = { onEvent: () => () => undefined, request };
  return {
    bridge,
    request,
    calls,
    sets: () => calls.filter((call) => call.call === "globalRulesSet"),
    resolves: () => calls.filter((call) => call.call === "globalRulesResolve"),
    /** What the host tells of its rules now, as a read would. */
    view,
    /** Another client changes what the host holds for one role, or takes it out with "". */
    put: (role: GlobalRules["roles"][number]["role"], text: string) => {
      rules = { all: rules.all, roles: [...rules.roles.filter((one) => one.role !== role), ...(text === "" ? [] : [{ role, text }])] };
    },
    reads: () => calls.filter((call) => call.call === "globalRulesGet").length,
    /** The calls of one kind sent so far. */
    sent: (kind: BoardCall["call"]) => calls.filter((call) => call.call === kind),
    /** What the host holds now. */
    rules: () => rules,
    /** What the host holds as specs defaults, after a change by another client if one is given. */
    specs: (change: Partial<AppSpecs> = {}) => (specs = { ...specs, ...change }),
    /** Holds back the host's answers to this call (sent, not applied) until the returned function is called. */
    hold: (kind: BoardCall["call"]) => {
      let letGo = () => undefined as void;
      held.set(
        kind,
        new Promise<void>((done) => {
          letGo = () => {
            held.delete(kind);
            done();
          };
        }),
      );
      return () => letGo();
    },
    /** The host refuses this call the next time it comes. */
    refuseNext: (kind: BoardCall["call"], why: string) => void refusals.set(kind, why),
  };
}

const entry = (page: ParentNode, key: string) => page.querySelector<HTMLButtonElement>(`.rules-entry[data-key="${key}"]`);
const editor = (page: ParentNode) => page.querySelector<HTMLTextAreaElement>(".rules-text");
const button = (page: ParentNode, words: string) => [...page.querySelectorAll<HTMLButtonElement>("button")].find((one) => one.textContent?.trim() === words);
const sizeOf = (page: ParentNode, key: string) => entry(page, key)?.querySelector(".rules-entry-bytes")?.textContent;

async function press(target: HTMLElement | null | undefined): Promise<void> {
  expect(target).toBeTruthy();
  await act(async () => {
    target?.click();
  });
}

/** Lets the host's answers land, however many turns one takes: a save of specs defaults is a read and a write. */
async function settle(): Promise<void> {
  await act(async () => {
    await new Promise((done) => setTimeout(done, 0));
  });
}

const specsTab = (page: ParentNode) => page.querySelector<HTMLButtonElement>("#settings-tab-specs");
const rulesTab = (page: ParentNode) => page.querySelector<HTMLButtonElement>("#settings-tab-rules");
const specsOn = (page: ParentNode) => page.querySelector<HTMLInputElement>('#settings-panel-specs input[type="checkbox"]');
const specsFolder = (page: ParentNode) => page.querySelector<HTMLInputElement>('#settings-panel-specs input[name="appSpecsFolder"]');

async function fill(input: HTMLInputElement | null | undefined, text: string): Promise<void> {
  expect(input).toBeTruthy();
  await act(async () => {
    if (input) {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, text);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    }
  });
}

async function type(page: ParentNode, text: string): Promise<void> {
  const area = editor(page);
  expect(area).not.toBeNull();
  await act(async () => {
    if (area) {
      // A textarea's own setter: React hears nothing of a value set past it.
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(area, text);
      area.dispatchEvent(new Event("input", { bubbles: true }));
    }
  });
}

describe("global rules, as the dialog keeps them", () => {
  it("normalizes a block as the host does and counts UTF-8 bytes", () => {
    expect(normalizeRules("  \n\t Use pnpm. \r\n ")).toBe("Use pnpm.");
    expect(normalizeRules("a\r\nb\rc")).toBe("a\nb\nc");
    expect(normalizeRules("a\u0000b\u0007c\u001b[31md\u007fe\u0085f")).toBe("abc[31mdef");
    expect(normalizeRules("\tkeep\ttabs\n and\nlines")).toBe("keep\ttabs\n and\nlines");
    expect(normalizeRules(" \r\n\t\u0000 ")).toBe("");
    expect(utf8Bytes("é")).toBe(2);
    expect(utf8Bytes("✓")).toBe(3);
    expect(utf8Bytes("🙂")).toBe(4);
    expect(utf8Bytes("héllo ✓")).toBe(10);
  });

  it("builds the one save from the changed blocks alone", () => {
    const saved = rulesByKey({ all: "A", roles: [{ role: "chief", text: "C" }] });
    expect(rulesSetCall(saved, {})).toBeNull();
    // Typed, then put back (or only padded): nothing to save.
    expect(rulesSetCall(saved, { all: "A \n", chief: "C" })).toBeNull();
    expect(rulesSetCall(noRules(), { worker: "  " })).toBeNull();
    const onlyAll = rulesSetCall(saved, { all: "B" });
    expect(onlyAll).toEqual({ call: "globalRulesSet", all: "B" });
    expect(onlyAll && "roles" in onlyAll).toBe(false);
    const onlyRoles = rulesSetCall(saved, { chief: "", lead: " L " });
    expect(onlyRoles).toEqual({ call: "globalRulesSet", roles: [{ role: "chief", text: "" }, { role: "lead", text: "L" }] });
    expect(onlyRoles && "all" in onlyRoles).toBe(false);
  });

  it("keeps the built-in instructions of the blocks that hold text, and none from a host that tells none", () => {
    expect(builtInByKey(undefined)).toEqual({});
    expect(builtInByKey(null)).toEqual({});
    expect(builtInByKey({ all: "", roles: [] })).toEqual({});
    const some = builtInByKey({
      all: "## Shared folder\n- One folder.\n",
      roles: [
        { role: "chief", text: "You are **@<name>**." },
        { role: "lead", text: " \n\t" },
        // A role of a newer host, which this window has no block for.
        { role: "oracle" as never, text: "Foretell." },
      ],
    });
    // As given, not trimmed: it is shown, never saved.
    expect(some).toEqual({ all: "## Shared folder\n- One folder.\n", chief: "You are **@<name>**." });
    // Nothing for all roles, as the host holds it now: that block has none, the roles keep theirs.
    expect(builtInByKey({ all: "", roles: [{ role: "chief", text: "You are **@<name>**." }] })).toEqual({ chief: "You are **@<name>**." });
  });
});

// Software Engineering Best Practices (BIP-03): what is read on the page, and the 10 texts, as
// the owner approved them, written out here a second time so a change to either is a change to
// both. The Architect / Advisor text is the two approved for the Advisor and for the Architect,
// each sentence as it was, in the one block of the role they became.
const HEADING = "Software Engineering Best Practices";
const HELP = "Apply recommended engineering principles and role-specific guidelines as editable drafts. You can edit or remove them at any time.";
const USE = "Use recommended rules";
const APPROVED = {
  all: [
    "- Favor simplicity, clarity and maintainability.",
    "- Design modular, reusable and cohesive components with clear responsibilities.",
    "- Prefer consistent patterns and standardized solutions across the project.",
    "- Treat refactoring, simplification and optimization as part of everyday development.",
    "- Eliminate duplication, dead code, obsolete implementations and unnecessary abstractions.",
    "- Improve existing solutions whenever better approaches emerge.",
    "- Focus on realistic use cases and failure scenarios. Avoid speculative complexity, unnecessary defensive programming and theoretical edge cases with no practical relevance. Account for rare failures when their impact is significant.",
    "- Optimize where there is a tangible benefit.",
    "- Write code that reads naturally and expresses its intent clearly.",
    "- Leave the codebase cleaner, simpler and easier to understand than you found it.",
    "- Independently investigate and verify information using available tools, documentation, knowledge bases and web search when useful. Respect explicit task restrictions.",
  ].join("\n"),
  chief: "Maintain architectural and engineering consistency across the entire project. Identify systemic problems and initiate improvements when they provide lasting value.",
  counsel: "Challenge unnecessary complexity, technical debt and flawed assumptions, including those of the user and the team. Recommend simpler and more effective alternatives.",
  lead: "Maintain consistency across related tasks and implementations. Identify opportunities to consolidate shared functionality and prevent architectural fragmentation.",
  worker: "Use meaningful names, straightforward control flow and well-structured code. Simplify existing implementations and remove obsolete code as part of your work.",
  frontend: "Build reusable components and consistent interaction patterns. Continuously improve usability, accessibility, visual quality and responsiveness.",
  architect:
    "Consider existing solutions before proposing new ones. Evaluate alternatives against simplicity, effectiveness, maintainability and long-term cost. Design cohesive modules with clear boundaries and minimal coupling. Favor extensible designs grounded in actual requirements. Avoid premature abstractions.",
  reviewer: "Identify unnecessary complexity, duplication, obsolete code and opportunities for simplification. Distinguish meaningful improvements from personal preferences.",
  tester: "Prioritize realistic workflows, regressions and meaningful failure scenarios. Write clear, reliable tests that verify observable behavior and survive internal refactoring.",
  designer: "Maintain visual consistency, clarity and attention to detail across related assets.",
};
/** The last bullet for all roles, written out once more: it stands there alone, in no role's own text. */
const VERIFY =
  "- Independently investigate and verify information using available tools, documentation, knowledge bases and web search when useful. Respect explicit task restrictions.";
/** What the host keeps of one block at most, in UTF-8 bytes (`GLOBAL_RULES_BLOCK_MAX_BYTES` in `cf-proto`). */
const HOST_BLOCK_MAX = 2500;
/** The 10 blocks, each with an approved text, in the order the dialog lists them. */
const TEN = ["all", "chief", "counsel", "lead", "worker", "frontend", "architect", "reviewer", "tester", "designer"] as const;
/** The roles among them, as a save names them. */
const approvedRoles = (...roles: Array<Exclude<keyof typeof APPROVED, "all">>) => roles.map((role) => ({ role, text: APPROVED[role] }));
const NINE_ROLES = approvedRoles("chief", "counsel", "lead", "worker", "frontend", "architect", "reviewer", "tester", "designer");
/** What names a field on the page or in the owner's list: read there, and never a line of a text. */
const FIELD_NAMES = [...RULE_ENTRIES.map((one) => one.label), "Image Designer"];

describe("the recommended rules, as approved", () => {
  it("are the 10 approved texts, character for character, one for every block, and none for an Advisor apart", () => {
    expect(RECOMMENDED_RULES).toEqual(APPROVED);
    expect(Object.keys(RECOMMENDED_RULES).sort()).toEqual([...TEN].sort());
    expect(RULE_ENTRIES.map((one) => one.key)).toEqual([...TEN]);
    expect("advisor" in RECOMMENDED_RULES).toBe(false);
    // The one role's text: what was approved for the Advisor, then for the Architect, no word changed.
    expect(RECOMMENDED_RULES.architect).toBe(
      [
        "Consider existing solutions before proposing new ones. Evaluate alternatives against simplicity, effectiveness, maintainability and long-term cost.",
        "Design cohesive modules with clear boundaries and minimal coupling. Favor extensible designs grounded in actual requirements. Avoid premature abstractions.",
      ].join(" "),
    );
    // What all roles share: eleven bullets, the last of them the one on verifying, and in no role's own text.
    const shared = APPROVED.all.split("\n");
    expect(shared.length).toBe(11);
    expect(shared.every((line) => line.startsWith("- "))).toBe(true);
    expect(shared.at(-1)).toBe(VERIFY);
    expect(utf8Bytes(APPROVED.all)).toBe(1044);
    for (const key of TEN) {
      const text = RECOMMENDED_RULES[key] ?? "";
      // Saved as it is: the host has nothing to trim or take out, and it is within the host's limit for a block.
      expect(normalizeRules(text)).toBe(text);
      expect(utf8Bytes(text)).toBeLessThanOrEqual(HOST_BLOCK_MAX);
      expect(text.split(VERIFY).length - 1).toBe(key === "all" ? 1 : 0);
      // The words of the page are no part of it: no heading, help or label, and no field's name as a line.
      for (const words of [HEADING, HELP, USE]) {
        expect(text).not.toContain(words);
      }
      for (const line of text.split("\n")) {
        expect(FIELD_NAMES).not.toContain(line.trim());
      }
    }
  });

  it("identifies every differing block split into empty vs replacing, ignoring normalized matches", () => {
    // Nothing held, nothing typed: all 10 are empty, none replacing.
    const freshDiff = recommendedDiff(noRules(), {});
    expect(freshDiff.empty).toEqual([...TEN]);
    expect(freshDiff.replacing).toEqual([]);
    expect(freshDiff.drafts).toEqual(APPROVED);
    expect(recommendedDrafts(noRules(), {})).toEqual(APPROVED);
    expect(rulesSetCall(noRules(), freshDiff.drafts)).toEqual({ call: "globalRulesSet", all: APPROVED.all, roles: NINE_ROLES });
    expect(recommendedDiff(noRules(), freshDiff.drafts)).toEqual({ drafts: {}, empty: [], replacing: [] });

    const saved = rulesByKey({
      all: APPROVED.all,
      roles: [
        { role: "chief", text: "C" },
        { role: "counsel", text: APPROVED.counsel },
        { role: "worker", text: "W" },
      ],
    });
    // `all` has only trailing whitespace over its matching saved text; `worker` is cleared; `tester` is spaces only; `lead` is custom draft.
    const drafts = { all: `${APPROVED.all}  \n`, lead: "L, typed", worker: "", tester: "  \n" };
    const diff = recommendedDiff(saved, drafts);
    expect(diff.replacing).toEqual(["chief", "lead"]);
    expect(diff.empty).toEqual(["worker", "frontend", "architect", "reviewer", "tester", "designer"]);
    expect(diff.drafts).toEqual({
      chief: APPROVED.chief,
      lead: APPROVED.lead,
      worker: APPROVED.worker,
      frontend: APPROVED.frontend,
      architect: APPROVED.architect,
      reviewer: APPROVED.reviewer,
      tester: APPROVED.tester,
      designer: APPROVED.designer,
    });
    // Once all differing drafts are staged, nothing differs anymore.
    expect(recommendedDiff(saved, { ...drafts, ...diff.drafts })).toEqual({ drafts: {}, empty: [], replacing: [] });
  });

  it("leaves a block out where told to: the one an unresolved conflict stands in for is neither filled nor replaced", () => {
    const skipped = recommendedDiff(noRules(), {}, "architect");
    expect(skipped.empty).toEqual(TEN.filter((key) => key !== "architect"));
    expect(skipped.replacing).toEqual([]);
    expect("architect" in skipped.drafts).toBe(false);
    // With text typed there too: it is not counted as one to replace.
    expect(recommendedDiff(noRules(), { architect: "Mine." }, "architect").replacing).toEqual([]);
    expect(recommendedDiff(noRules(), { architect: "Mine." }).replacing).toEqual(["architect"]);
  });
});

describe("AppSettingsDialog", () => {
  it("says which host it edits and warns against secrets", async () => {
    const host = rulesHost({ all: "", roles: [] });
    const page = await mount(<AppSettingsDialog key="local:1" bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(page.querySelector("dialog.app-settings")).not.toBeNull();
    expect(page.querySelector("#app-settings-title")?.textContent).toBe("Settings");
    expect(page.querySelector(".settings-host")?.textContent).toBe("Host: Local");
    expect(page.querySelector(".settings-host")?.getAttribute("data-remote")).toBeNull();
    expect(page.querySelector(".settings-head")?.textContent).toContain("Do not store secrets or tokens here");
    expect([...page.querySelectorAll('[role="tab"]')].map((tab) => tab.textContent)).toEqual(["Global rules", "Specs defaults"]);
    expect(page.querySelector("#settings-tab-rules")?.getAttribute("aria-selected")).toBe("true");

    await show(<AppSettingsDialog key="zeewin2:2" bridge={host.bridge} hostLabel="Windows Box" isRemote host={NEW_HOST} onClose={() => undefined} />);
    expect(page.querySelector(".settings-host")?.textContent).toBe("Host: Windows Box");
    expect(page.querySelector(".settings-host")?.getAttribute("data-remote")).toBe("true");
    expect(page.querySelector(".settings-head")?.textContent).toContain("Do not store secrets or tokens here");
  });

  it("lists the ten blocks in four groups, with filled flags and UTF-8 byte counts", async () => {
    const host = rulesHost({
      all: "héllo ✓",
      roles: [
        { role: "chief", text: "日本語" },
        { role: "reviewer", text: "🙂" },
      ],
    });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);

    const groups = [...page.querySelectorAll(".rules-group")].map((group) => [
      group.querySelector(".rules-group-title")?.textContent,
      [...group.querySelectorAll(".rules-entry-label")].map((label) => label.textContent),
    ]);
    expect(groups).toEqual([
      ["Shared", ["All roles"]],
      ["Leadership", ["Chief", "Counsel", "Lead"]],
      ["Taking roles", ["Worker", "Frontend", "Architect / Advisor", "Reviewer", "Tester"]],
      ["Media", ["Image designer"]],
    ]);
    const keys = [...page.querySelectorAll<HTMLElement>(".rules-entry")].map((one) => one.dataset.key);
    expect(keys).toEqual(["all", "chief", "counsel", "lead", "worker", "frontend", "architect", "reviewer", "tester", "designer"]);
    expect(keys).toEqual(RULE_ENTRIES.map((one) => one.key));

    const filled = [...page.querySelectorAll<HTMLElement>('.rules-entry[data-filled="true"]')].map((one) => one.dataset.key);
    expect(filled).toEqual(["all", "chief", "reviewer"]);
    // Bytes, not characters: 7 characters are 10 bytes, 3 are 9, 1 (two UTF-16 units) is 4.
    expect(sizeOf(page, "all")).toBe("10 / 2,500");
    expect(sizeOf(page, "chief")).toBe("9 / 2,500");
    expect(sizeOf(page, "reviewer")).toBe("4 / 2,500");
    expect(sizeOf(page, "worker")).toBe("empty");
    expect(entry(page, "chief")?.getAttribute("aria-label")).toBe("Chief: filled, 9 B of 2,500 B");
    expect(entry(page, "counsel")?.getAttribute("aria-label")).toBe("Counsel: empty");

    // One editor, on the block picked.
    expect(entry(page, "all")?.getAttribute("aria-current")).toBe("true");
    expect(editor(page)?.value).toBe("héllo ✓");
    expect(page.querySelector(".rules-meter-count")?.textContent).toBe("10 / 2,500 B");
    await press(entry(page, "chief"));
    expect(page.querySelectorAll(".rules-text").length).toBe(1);
    expect(editor(page)?.value).toBe("日本語");
    expect(editor(page)?.getAttribute("aria-label")).toBe("Rules for Chief");
    expect(page.querySelector(".rules-meter-count")?.textContent).toBe("9 / 2,500 B");

    await type(page, "日本語 ✓");
    expect(sizeOf(page, "chief")).toBe("13 / 2,500");
    expect(entry(page, "chief")?.getAttribute("aria-label")).toBe("Chief: filled, 13 B of 2,500 B, edited, not saved");
  });

  it("blocks a block over the host's limit, in the editor, in the list and at Save", async () => {
    const host = rulesHost({ all: "", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    const save = button(page, "Save");
    expect(save?.disabled).toBe(true);

    // 1,250 two-byte characters are exactly 2,500 bytes: allowed, and a new line after them is not counted.
    await press(entry(page, "frontend"));
    await type(page, `${"é".repeat(1250)}\n`);
    expect(sizeOf(page, "frontend")).toBe("2,500 / 2,500");
    expect(entry(page, "frontend")?.dataset.over).toBeUndefined();
    expect(page.querySelector("#rules-over")).toBeNull();
    expect(save?.disabled).toBe(false);

    // One byte more is too many, though it is far under 2,500 characters.
    await type(page, `${"é".repeat(1250)}a`);
    expect(sizeOf(page, "frontend")).toBe("2,501 / 2,500");
    expect(entry(page, "frontend")?.dataset.over).toBe("true");
    expect(editor(page)?.getAttribute("aria-invalid")).toBe("true");
    const alert = page.querySelector("#rules-over");
    expect(alert?.getAttribute("role")).toBe("alert");
    expect(alert?.textContent).toContain("2,501 B is 1 B over the limit of 2,500 B");
    expect(page.querySelector(".rules-meter")?.getAttribute("data-tone")).toBe("over");
    expect(save?.disabled).toBe(true);

    // Another block edited and fine: Save stays blocked, and says by which block.
    await press(entry(page, "chief"));
    await type(page, "Short and fine.");
    expect(page.querySelector("#rules-over")).toBeNull();
    expect(save?.disabled).toBe(true);
    const named = page.querySelector(".rules-over-list");
    expect(named?.textContent).toContain("Over the limit: Frontend");
    await press(named?.querySelector<HTMLButtonElement>("button"));
    expect(entry(page, "frontend")?.getAttribute("aria-current")).toBe("true");
    await act(async () => {
      save?.click();
    });
    expect(host.sets()).toEqual([]);

    await type(page, "é".repeat(1250));
    expect(save?.disabled).toBe(false);
  });

  it("takes the limit from the host, not from a number of its own", async () => {
    const host = rulesHost({ all: "", roles: [] }, { blockMaxBytes: 12 });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await type(page, "twelve bytes");
    expect(page.querySelector(".rules-meter-count")?.textContent).toBe("12 / 12 B");
    expect(button(page, "Save")?.disabled).toBe(false);
    await type(page, "thirteen byte");
    expect(page.querySelector("#rules-over")?.textContent).toContain("13 B is 1 B over the limit of 12 B");
    expect(button(page, "Save")?.disabled).toBe(true);
  });

  it("keeps every draft across blocks and sections, and saves only what changed", async () => {
    const host = rulesHost(
      { all: "A", roles: [{ role: "chief", text: "C" }, { role: "worker", text: "W" }] },
      { notified: ["pantry/@chief", "ledger/@lead1"] },
    );
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    const save = button(page, "Save");
    expect(save?.disabled).toBe(true);
    expect(page.querySelector(".settings-foot-status")?.textContent).toContain("No unsaved changes.");

    await press(entry(page, "lead"));
    await type(page, "L rules  \n");
    await press(entry(page, "worker"));
    expect(editor(page)?.value).toBe("W");
    await press(button(page, "Clear block"));
    expect(editor(page)?.value).toBe("");
    expect(page.querySelector(".rules-editor-foot")?.textContent).toContain("saving clears this block");
    // Only padded: the host would keep the same text, so it is no edit.
    await press(entry(page, "chief"));
    await type(page, "C\n\n");

    // Nothing typed went with the block that was left, or with a look at the other section.
    await press(page.querySelector<HTMLButtonElement>("#settings-tab-specs"));
    expect(page.querySelector<HTMLElement>("#settings-panel-rules")?.hidden).toBe(true);
    expect(page.querySelector("#settings-tab-rules")?.textContent).toBe("Global rules2 unsaved");
    await press(page.querySelector<HTMLButtonElement>("#settings-tab-rules"));
    await press(entry(page, "lead"));
    expect(editor(page)?.value).toBe("L rules  \n");
    const edited = [...page.querySelectorAll<HTMLElement>('.rules-entry[data-dirty="true"]')].map((one) => one.dataset.key);
    expect(edited).toEqual(["lead", "worker"]);
    expect(entry(page, "lead")?.textContent).toContain("edited");
    expect(sizeOf(page, "worker")).toBe("empty");
    expect(page.querySelector(".settings-foot-status")?.textContent).toContain("2 blocks edited, not saved yet.");

    await press(save);
    const sets = host.sets();
    expect(sets).toEqual([{ call: "globalRulesSet", roles: [{ role: "lead", text: "L rules" }, { role: "worker", text: "" }] }]);
    expect(sets[0] && "all" in sets[0]).toBe(false);

    // Saved: who was told, the host's own text in the editor, and nothing left to save.
    const said = page.querySelector(".rules-saved");
    expect(said?.getAttribute("role")).toBe("status");
    expect(said?.textContent).toContain("Saved 2 blocks.");
    expect([...page.querySelectorAll(".rules-seat")].map((seat) => seat.textContent)).toEqual(["pantry/@chief", "ledger/@lead1"]);
    expect(page.querySelectorAll('.rules-entry[data-dirty="true"]').length).toBe(0);
    expect(page.querySelector("#settings-tab-rules")?.textContent).toBe("Global rules");
    expect(editor(page)?.value).toBe("L rules");
    expect(sizeOf(page, "lead")).toBe("7 / 2,500");
    expect(entry(page, "worker")?.dataset.filled).toBeUndefined();
    expect(save?.disabled).toBe(true);

    // The block for all roles alone: cleared with an empty text, and no role is named.
    await press(entry(page, "all"));
    await press(button(page, "Clear block"));
    expect(button(page, "Revert to saved")).toBeTruthy();
    await press(save);
    const second = host.sets()[1];
    expect(second).toEqual({ call: "globalRulesSet", all: "" });
    expect(second && "roles" in second).toBe(false);
    expect(entry(page, "all")?.dataset.filled).toBeUndefined();
  });

  it("puts a block back as saved, and says so when nobody needed telling", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await type(page, "A, edited");
    expect(button(page, "Save")?.disabled).toBe(false);
    await press(button(page, "Revert to saved"));
    expect(editor(page)?.value).toBe("A");
    expect(button(page, "Revert to saved")).toBeUndefined();
    expect(button(page, "Save")?.disabled).toBe(true);

    await type(page, "B");
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", all: "B" }]);
    expect(page.querySelector(".rules-saved")?.textContent).toBe("Saved 1 block. No running Chief, Lead or Counsel needed a note.");
  });

  it("keeps what was typed when the host refuses a save", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req) =>
        req.op === "board" && req.call.call === "globalRulesSet" ? { kind: "error", code: "refused", message: "only you may change the global rules" } : host.request(req),
    };
    const page = await mount(<AppSettingsDialog bridge={bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await type(page, "B");
    await press(button(page, "Save"));
    expect(page.querySelector('.settings-foot-status [role="alert"]')?.textContent).toBe("Not saved: only you may change the global rules");
    expect(editor(page)?.value).toBe("B");
    expect(entry(page, "all")?.dataset.dirty).toBe("true");
    expect(button(page, "Save")?.disabled).toBe(false);
  });

  it("on a host too old for global rules, says so and asks it nothing, while Specs defaults work", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let opened = 0;
    const page = await mount(
      <AppSettingsDialog bridge={host.bridge} hostLabel="Old Box" isRemote host={OLD_HOST} onOpenMachineSettings={() => (opened += 1)} onClose={() => undefined} />,
    );
    const rulesPanel = page.querySelector<HTMLElement>("#settings-panel-rules");
    expect(rulesPanel?.textContent).toContain("This host is too old for global rules");
    expect(rulesPanel?.textContent).toContain("The host on Old Box does not know global rules yet. Update it");
    expect(page.querySelector(".rules-rail")).toBeNull();
    expect(editor(page)).toBeNull();
    expect(host.reads()).toBe(0);
    await press(button(page, "Machine settings…"));
    expect(opened).toBe(1);

    // The other section is the same as on any host.
    await press(page.querySelector<HTMLButtonElement>("#settings-tab-specs"));
    await settle();
    expect(page.querySelector<HTMLElement>("#settings-panel-specs")?.hidden).toBe(false);
    expect(host.calls).toContainEqual({ call: "specsGet" });
    await press(page.querySelector<HTMLInputElement>('#settings-panel-specs input[type="checkbox"]'));
    await press(button(page, "Save defaults"));
    await settle();
    expect(host.calls).toContainEqual({ call: "specsSet", on: true, folder: null, variant: "core" });
    expect(host.reads()).toBe(0);
    expect(host.sets()).toEqual([]);
  });

  it("treats a host that names nothing it can do as too old", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
    expect(page.textContent).toContain("This host is too old for global rules");
    expect(host.reads()).toBe(0);
  });

  it("does not call a host too old because the connection dropped for a moment", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" connected host={NEW_HOST} onClose={() => undefined} />);
    await type(page, "A, edited");
    // Not connected: the window knows no host, so nothing it can do either.
    await show(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" connected={false} onClose={() => undefined} />);
    expect(page.textContent).not.toContain("too old");
    expect(editor(page)?.value).toBe("A, edited");
    expect(page.querySelector(".settings-foot-status")?.textContent).toContain("Not connected to the host");
    expect(button(page, "Save")?.disabled).toBe(true);
    await show(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" connected host={NEW_HOST} onClose={() => undefined} />);
    expect(editor(page)?.value).toBe("A, edited");
    expect(button(page, "Save")?.disabled).toBe(false);
    expect(host.reads()).toBe(1);
  });

  it("shows why the rules could not be read, and reads them again when asked", async () => {
    const host = rulesHost({ all: "A", roles: [] }, { refuseReads: 1 });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(page.textContent).toContain("The global rules could not be read");
    expect(page.querySelector('#settings-panel-rules [role="alert"]')?.textContent).toBe("global rules are not wired on this host yet");
    expect(page.textContent).not.toContain("too old");
    expect(editor(page)).toBeNull();
    expect(entry(page, "all")?.disabled).toBe(true);
    expect(button(page, "Save")?.disabled).toBe(true);
    // Specs defaults are not read behind it: only when they are shown.
    expect(host.calls).not.toContainEqual({ call: "specsGet" });

    await press(button(page, "Try again"));
    await act(async () => {
      await Promise.resolve();
    });
    expect(host.reads()).toBe(2);
    expect(editor(page)?.value).toBe("A");
    expect(entry(page, "all")?.disabled).toBe(false);
  });

  it("starts afresh when the machine or connection it is keyed by changes", async () => {
    const local = rulesHost({ all: "Local rules", roles: [] });
    const remote = rulesHost({ all: "", roles: [{ role: "tester", text: "Remote tester rules" }] });
    const page = await mount(<AppSettingsDialog key="local:1" bridge={local.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await press(entry(page, "chief"));
    await type(page, "A draft for the local host");
    expect(entry(page, "chief")?.dataset.dirty).toBe("true");

    // The same key: the same dialog, and the draft with it.
    await show(<AppSettingsDialog key="local:1" bridge={local.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(editor(page)?.value).toBe("A draft for the local host");
    expect(local.reads()).toBe(1);

    // The same machine connected to anew: read again, the draft gone.
    await show(<AppSettingsDialog key="local:2" bridge={local.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(local.reads()).toBe(2);
    expect(entry(page, "all")?.getAttribute("aria-current")).toBe("true");
    expect(editor(page)?.value).toBe("Local rules");
    expect(page.querySelectorAll('.rules-entry[data-dirty="true"]').length).toBe(0);

    // Another machine: its own rules, under its own name.
    await show(<AppSettingsDialog key="zeewin2:3" bridge={remote.bridge} hostLabel="Windows Box" isRemote host={NEW_HOST} onClose={() => undefined} />);
    expect(remote.reads()).toBe(1);
    expect(page.querySelector(".settings-host")?.textContent).toBe("Host: Windows Box");
    expect(editor(page)?.value).toBe("");
    expect([...page.querySelectorAll<HTMLElement>('.rules-entry[data-filled="true"]')].map((one) => one.dataset.key)).toEqual(["tester"]);
  });

  it("asks before closing with rules edited and not saved, and never by a browser dialog", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => (closed += 1)} />);
    const dialog = page.querySelector<HTMLDialogElement>("dialog");
    await type(page, "A, edited");

    await press(button(page, "Close"));
    expect(closed).toBe(0);
    expect(page.querySelector(".settings-leave")?.textContent).toContain("1 global rules block is edited and not saved.");
    await press(button(page, "Keep editing"));
    expect(page.querySelector(".settings-leave")).toBeNull();
    expect(editor(page)?.value).toBe("A, edited");

    // Esc and a press behind the dialog ask the same.
    const esc = new Event("cancel", { cancelable: true });
    await act(async () => {
      dialog?.dispatchEvent(esc);
    });
    expect(esc.defaultPrevented).toBe(true);
    expect(page.querySelector(".settings-leave")).not.toBeNull();
    await press(button(page, "Keep editing"));
    await act(async () => {
      dialog?.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    });
    expect(closed).toBe(0);
    expect(page.querySelector(".settings-leave")).not.toBeNull();

    await press(button(page, "Discard and close"));
    expect(closed).toBe(1);
  });

  it("closes at once with nothing unsaved", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => (closed += 1)} />);
    const esc = new Event("cancel", { cancelable: true });
    await act(async () => {
      page.querySelector("dialog")?.dispatchEvent(esc);
    });
    expect(esc.defaultPrevented).toBe(false);
    await press(button(page, "Close"));
    expect(closed).toBe(1);
    expect(page.querySelector(".settings-leave")).toBeNull();
  });

  it("reads Specs defaults when they are first shown, so a folder edit cannot turn off what another client turned on", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await settle();
    // Open on Global rules, with specs off: Specs defaults are neither drawn nor read behind it.
    expect(host.sent("specsGet")).toEqual([]);
    expect(specsFolder(page)).toBeNull();

    // A second client turns specs on.
    host.specs({ on: true });
    await press(specsTab(page));
    await settle();
    expect(host.sent("specsGet").length).toBe(1);
    expect(specsOn(page)?.checked).toBe(true);

    // On this first visit, only the folder is changed.
    await fill(specsFolder(page), "docs/specs");
    await press(button(page, "Save defaults"));
    await settle();
    expect(host.sent("specsSet")).toEqual([{ call: "specsSet", on: true, folder: "docs/specs", variant: "core" }]);
    expect(host.specs().on).toBe(true);
  });

  it("saves back only what was changed in Specs defaults: the rest goes as the host holds it at the save", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} initialSection="specs" onClose={() => undefined} />);
    await settle();
    expect(specsOn(page)?.checked).toBe(false);
    await fill(specsFolder(page), "docs/specs");

    // A look at Global rules and back keeps the draft, while a second client turns specs on
    // and picks another variant. The section still shows what it read when it was opened.
    await press(rulesTab(page));
    host.specs({ on: true, variant: "tdd" });
    await press(specsTab(page));
    await settle();
    expect(specsFolder(page)?.value).toBe("docs/specs");
    expect(specsOn(page)?.checked).toBe(false);

    await press(button(page, "Save defaults"));
    await settle();
    expect(host.sent("specsSet")).toEqual([{ call: "specsSet", on: true, folder: "docs/specs", variant: "tdd" }]);
    // The form now shows what the host holds, and none of it counts as an edit.
    expect(specsOn(page)?.checked).toBe(true);
    expect(specsFolder(page)?.value).toBe("docs/specs");
    expect(page.querySelector('#settings-panel-specs [role="status"]')?.textContent).toBe("App default specs saved: on (tdd in docs/specs).");
    expect(button(page, "Save defaults")?.disabled).toBe(true);

    // What the person does change is sent as they set it.
    await press(specsOn(page));
    await press(button(page, "Save defaults"));
    await settle();
    expect(host.sent("specsSet")[1]).toEqual({ call: "specsSet", on: false, folder: "docs/specs", variant: "tdd" });
  });

  it("after a refused Specs defaults save, still counts only the person's changes as edits", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} initialSection="specs" onClose={() => undefined} />);
    await settle();
    await fill(specsFolder(page), "../outside");
    host.specs({ on: true });
    host.refuseNext("specsSet", "the specs folder must stay inside the project");
    await press(button(page, "Save defaults"));
    await settle();
    expect(page.querySelector('#settings-panel-specs [role="alert"]')?.textContent).toBe("the specs folder must stay inside the project");
    expect(host.specs()).toEqual({ on: true, folder: null, variant: null });
    // The draft is kept, and the checkbox follows the host: it was never the person's edit.
    expect(specsFolder(page)?.value).toBe("../outside");
    expect(specsOn(page)?.checked).toBe(true);
    await fill(specsFolder(page), "");
    expect(button(page, "Save defaults")?.disabled).toBe(true);

    await fill(specsFolder(page), "docs/specs");
    await press(button(page, "Save defaults"));
    await settle();
    expect(host.sent("specsSet")[1]).toEqual({ call: "specsSet", on: true, folder: "docs/specs", variant: "core" });
  });

  it("waits for a save already sent before it closes, and does not offer to discard it", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => (closed += 1)} />);
    const dialog = page.querySelector<HTMLDialogElement>("dialog");
    await type(page, "B");
    const answer = host.hold("globalRulesSet");
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", all: "B" }]);
    expect(host.rules().all).toBe("A");

    // Close, Esc, a press behind the dialog: none closes it, and none offers to discard what is on its way.
    await press(button(page, "Close"));
    expect(closed).toBe(0);
    expect(button(page, "Discard and close")).toBeUndefined();
    const strip = page.querySelector(".settings-leave");
    expect(strip?.getAttribute("role")).toBe("status");
    expect(strip?.textContent).toContain("Saving the global rules");
    const esc = new Event("cancel", { cancelable: true });
    await act(async () => {
      dialog?.dispatchEvent(esc);
      dialog?.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    });
    expect(esc.defaultPrevented).toBe(true);
    // A browser that closes the dialog at a second Esc all the same: shown again, not closed.
    await act(async () => {
      dialog?.removeAttribute("open");
      dialog?.dispatchEvent(new Event("close"));
    });
    expect(dialog?.open).toBe(true);
    expect(closed).toBe(0);
    expect(button(page, "Discard and close")).toBeUndefined();

    // The host answers: saved, and only now closed.
    await act(async () => {
      answer();
    });
    await settle();
    expect(host.rules().all).toBe("B");
    expect(closed).toBe(1);
  });

  it("takes the discard question back once the edits it asked about are being saved", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => (closed += 1)} />);
    await type(page, "B");
    await press(button(page, "Close"));
    expect(button(page, "Discard and close")).toBeTruthy();

    const answer = host.hold("globalRulesSet");
    await press(button(page, "Save"));
    expect(host.sets().length).toBe(1);
    expect(button(page, "Discard and close")).toBeUndefined();
    expect(page.querySelector(".settings-leave")).toBeNull();

    // Saved as asked, and still open: the question was answered by saving, not by leaving.
    await act(async () => {
      answer();
    });
    await settle();
    expect(closed).toBe(0);
    expect(page.querySelector(".rules-saved")?.textContent).toContain("Saved 1 block.");
    // A later edit does not bring the old question back.
    await type(page, "C");
    expect(page.querySelector(".settings-leave")).toBeNull();
  });

  it("stays open when the save it waited for is refused: back on the rules, with what was typed and the host's words", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => (closed += 1)} />);
    await type(page, "B");
    const answer = host.hold("globalRulesSet");
    host.refuseNext("globalRulesSet", "only you may change the global rules");
    await press(button(page, "Save"));
    await press(specsTab(page));
    await press(button(page, "Close"));
    expect(page.querySelector(".settings-leave")?.textContent).toContain("Saving the global rules");

    await act(async () => {
      answer();
    });
    await settle();
    expect(closed).toBe(0);
    expect(host.rules().all).toBe("A");
    expect(page.querySelector(".settings-leave")).toBeNull();
    expect(rulesTab(page)?.getAttribute("aria-selected")).toBe("true");
    expect(editor(page)?.value).toBe("B");
    expect(page.querySelector('#settings-panel-rules .settings-foot-status [role="alert"]')?.textContent).toBe("Not saved: only you may change the global rules");

    // Nothing is on its way now, so what was not saved may be discarded.
    await press(button(page, "Close"));
    await press(button(page, "Discard and close"));
    expect(closed).toBe(1);
  });

  it("waits for a Specs defaults save the same way, its read and its write, then asks about rules still only typed", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => (closed += 1)} />);
    await type(page, "B");
    await press(specsTab(page));
    await settle();
    await press(specsOn(page));
    // The save's own read is slow: the save is on its way from the press on.
    const answer = host.hold("specsGet");
    await press(button(page, "Save defaults"));
    await press(button(page, "Close"));
    expect(closed).toBe(0);
    expect(button(page, "Discard and close")).toBeUndefined();
    expect(page.querySelector(".settings-leave")?.textContent).toContain("Saving the specs defaults");

    await act(async () => {
      answer();
    });
    await settle();
    expect(host.specs().on).toBe(true);
    // Saved. The rules block was never sent, so it is asked about as at any close.
    expect(closed).toBe(0);
    expect(page.querySelector(".settings-leave")?.textContent).toContain("1 global rules block is edited and not saved.");
    await press(button(page, "Discard and close"));
    expect(closed).toBe(1);
    expect(host.sets()).toEqual([]);
  });

  it("stays on Specs defaults when the save it waited for is refused, and closes after one that is saved", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} initialSection="specs" onClose={() => (closed += 1)} />);
    await settle();
    await press(specsOn(page));
    let answer = host.hold("specsSet");
    host.refuseNext("specsSet", "the ledger is read-only");
    await press(button(page, "Save defaults"));
    await settle();
    await press(rulesTab(page));
    await press(button(page, "Close"));
    expect(page.querySelector(".settings-leave")?.textContent).toContain("Saving the specs defaults");
    await act(async () => {
      answer();
    });
    await settle();
    expect(closed).toBe(0);
    expect(page.querySelector(".settings-leave")).toBeNull();
    expect(specsTab(page)?.getAttribute("aria-selected")).toBe("true");
    expect(page.querySelector('#settings-panel-specs [role="alert"]')?.textContent).toBe("the ledger is read-only");
    expect(specsOn(page)?.checked).toBe(true);

    answer = host.hold("specsSet");
    await press(button(page, "Save defaults"));
    await settle();
    await press(button(page, "Close"));
    expect(closed).toBe(0);
    await act(async () => {
      answer();
    });
    await settle();
    expect(host.specs().on).toBe(true);
    expect(closed).toBe(1);
  });

  it("is held open only by a refusal of the save it waited for, not by an older one still shown", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} initialSection="specs" onClose={() => (closed += 1)} />);
    await settle();
    await press(specsOn(page));
    host.refuseNext("specsSet", "the ledger is read-only");
    await press(button(page, "Save defaults"));
    await settle();
    expect(page.querySelector('#settings-panel-specs [role="alert"]')?.textContent).toBe("the ledger is read-only");

    // That refusal stays on its section while a rules save is sent, waited for, and saved.
    await press(rulesTab(page));
    await type(page, "B");
    const answer = host.hold("globalRulesSet");
    await press(button(page, "Save"));
    await press(button(page, "Close"));
    expect(closed).toBe(0);
    await act(async () => {
      answer();
    });
    await settle();
    expect(host.rules().all).toBe("B");
    expect(closed).toBe(1);
  });
});

/**
 * Built-in instructions as a host tells them: headings, a handle in bold, a command in
 * backticks, a bracketed note, new lines and spaces at the ends. Reviewer's holds no text,
 * and most roles are not named at all.
 */
const BUILT_IN: GlobalRules = {
  all: "## Shared folder\n- Others work in this folder at the same time as you.\n\n[Counsel is not given the shared-folder rule.]\n\n## User's global rules (precedence)\nThe user's rules come last.",
  roles: [
    {
      role: "chief",
      text: "You are **@<name>**, the Chief of this project on a ConsensFlow board.\n\n## Commands\n[This role's board commands: MCP tools or `cf4` commands.]",
    },
    { role: "worker", text: "You are a worker (**@<name>**) on a ConsensFlow board.\n\n## Your role\n- Complete the task you hold.\n  Kept as it is, spaces and all.  " },
    { role: "reviewer", text: " \n" },
  ],
};
const builtInToggle = (page: ParentNode) => page.querySelector<HTMLButtonElement>(".rules-builtin-toggle");
const builtInPanel = (page: ParentNode) => page.querySelector<HTMLElement>("#rules-builtin");
const builtInText = (page: ParentNode) => page.querySelector<HTMLElement>(".rules-builtin-text");
const marked = (page: ParentNode, kind: string) => [...page.querySelectorAll(`.rules-builtin-text [data-line="${kind}"]`)].map((line) => line.textContent);

describe("the built-in instructions above the rules editor", () => {
  it("are folded until asked for, behind a button above the editor that names the block", async () => {
    const host = rulesHost({ all: "", roles: [] }, { builtIn: BUILT_IN });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);

    const toggle = builtInToggle(page);
    expect(toggle?.tagName).toBe("BUTTON");
    expect(toggle?.type).toBe("button");
    expect(toggle?.disabled).toBe(false);
    expect(toggle?.getAttribute("aria-expanded")).toBe("false");
    expect(toggle?.getAttribute("aria-label")).toBe("Built-in instructions for All roles");
    // What is seen on it is in its name, for a person who asks for it by voice.
    expect(toggle?.textContent).toBe("Built-in instructions");
    expect(toggle?.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true");

    // What it opens is there to be named, and shows nothing yet.
    const panel = page.querySelector<HTMLElement>(`#${toggle?.getAttribute("aria-controls")}`);
    expect(panel).not.toBeNull();
    expect(panel).toBe(builtInPanel(page));
    expect(panel?.hidden).toBe(true);
    expect(panel?.textContent).toBe("");
    expect(builtInText(page)).toBeNull();
    expect(page.textContent).not.toContain("Shared folder");

    // Above the editor, inside the one editor section.
    const area = editor(page);
    expect(toggle?.closest(".rules-editor")).toBe(area?.closest(".rules-editor"));
    expect(toggle && area ? toggle.compareDocumentPosition(area) & Node.DOCUMENT_POSITION_FOLLOWING : 0).toBeTruthy();
    expect(panel && area ? panel.compareDocumentPosition(area) & Node.DOCUMENT_POSITION_FOLLOWING : 0).toBeTruthy();
  });

  it("open on the exact text of the block picked, and follow the pick", async () => {
    const host = rulesHost({ all: "", roles: [] }, { builtIn: BUILT_IN });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);

    await press(builtInToggle(page));
    expect(builtInToggle(page)?.getAttribute("aria-expanded")).toBe("true");
    expect(builtInPanel(page)?.hidden).toBe(false);
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.all);
    // Said to be ConsensFlow's own and read-only, and reached by keyboard to be scrolled.
    expect(page.querySelector(".rules-builtin-tag")?.textContent).toBe("Read-only");
    expect(page.querySelector(".rules-builtin-note")?.textContent).toBe(
      "Read-onlyGiven by ConsensFlow to every team member, ahead of your rules. Not counted in your 2,500 B.",
    );
    expect(builtInText(page)?.getAttribute("role")).toBe("region");
    expect(builtInText(page)?.getAttribute("aria-label")).toBe("Built-in instructions for All roles, read-only");
    expect(builtInText(page)?.tabIndex).toBe(0);
    // Drawn apart, and changed in nothing: headings, and the notes that stand in for a project's own parts.
    expect(marked(page, "heading")).toEqual(["## Shared folder", "## User's global rules (precedence)"]);
    expect(marked(page, "note")).toEqual(["[Counsel is not given the shared-folder rule.]"]);

    // Another block: still open, now on that block's text.
    await press(entry(page, "chief"));
    expect(builtInToggle(page)?.getAttribute("aria-expanded")).toBe("true");
    expect(builtInToggle(page)?.getAttribute("aria-label")).toBe("Built-in instructions for Chief");
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.roles[0]?.text);
    expect(builtInText(page)?.getAttribute("aria-label")).toBe("Built-in instructions for Chief, read-only");
    expect(page.querySelector(".rules-builtin-note")?.textContent).toContain("Given by ConsensFlow to every Chief, ahead of your rules.");
    expect(marked(page, "note")).toEqual(["[This role's board commands: MCP tools or `cf4` commands.]"]);

    await press(entry(page, "worker"));
    expect(builtInToggle(page)?.getAttribute("aria-label")).toBe("Built-in instructions for Worker");
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.roles[1]?.text);
    expect(page.querySelectorAll(".rules-builtin-text").length).toBe(1);

    // Folded again, it stays folded on the next block.
    await press(builtInToggle(page));
    expect(builtInToggle(page)?.getAttribute("aria-expanded")).toBe("false");
    expect(builtInPanel(page)?.hidden).toBe(true);
    expect(builtInPanel(page)?.textContent).toBe("");
    await press(entry(page, "all"));
    expect(builtInToggle(page)?.getAttribute("aria-expanded")).toBe("false");
    expect(builtInPanel(page)?.hidden).toBe(true);
  });

  it("are read only: no part of what is typed, counted or saved", async () => {
    const host = rulesHost({ all: "", roles: [{ role: "chief", text: "日本語" }] }, { builtIn: BUILT_IN });
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => (closed += 1)} />);
    const save = button(page, "Save");
    const untouched = () => {
      expect(page.querySelector(".rules-meter-count")?.textContent).toBe("0 / 2,500 B");
      expect(sizeOf(page, "all")).toBe("empty");
      expect(sizeOf(page, "chief")).toBe("9 / 2,500");
      expect(sizeOf(page, "worker")).toBe("empty");
      expect(entry(page, "all")?.dataset.filled).toBeUndefined();
      expect(page.querySelectorAll('.rules-entry[data-dirty="true"]').length).toBe(0);
      expect(editor(page)?.value).toBe("");
      expect(save?.disabled).toBe(true);
      expect(page.querySelector(".settings-foot-status")?.textContent).toContain("No unsaved changes.");
      expect(page.querySelector("#settings-tab-rules")?.textContent).toBe("Global rules");
    };
    untouched();

    await press(builtInToggle(page));
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.all);
    untouched();
    // Nothing in it can be typed in or pressed, and the one editor is still the person's.
    expect(builtInPanel(page)?.querySelector("textarea, input, select, button, [contenteditable]")).toBeNull();
    expect(page.querySelectorAll(".rules-text").length).toBe(1);
    expect(page.querySelectorAll("textarea").length).toBe(1);

    // A block with rules of the person's: its count is of those rules alone.
    await press(entry(page, "chief"));
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.roles[0]?.text);
    expect(page.querySelector(".rules-meter-count")?.textContent).toBe("9 / 2,500 B");
    expect(save?.disabled).toBe(true);
    await press(entry(page, "all"));
    untouched();

    // What is typed is counted and saved, alone.
    await type(page, "Use pnpm.");
    expect(page.querySelector(".rules-meter-count")?.textContent).toBe("9 / 2,500 B");
    expect(sizeOf(page, "all")).toBe("9 / 2,500");
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.all);
    await press(save);
    expect(host.sets()).toEqual([{ call: "globalRulesSet", all: "Use pnpm." }]);
    expect(host.rules()).toEqual({ all: "Use pnpm.", roles: [{ role: "chief", text: "日本語" }] });
    expect(page.querySelector(".rules-saved")?.textContent).toContain("Saved 1 block.");
    // Still open after the save, on the same text.
    expect(builtInToggle(page)?.getAttribute("aria-expanded")).toBe("true");
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.all);

    // Open, they hold nothing unsaved: the dialog closes at once.
    await press(button(page, "Close"));
    expect(closed).toBe(1);
    expect(page.querySelector(".settings-leave")).toBeNull();
  });

  it("are left out, button and all, on a host that tells none", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(editor(page)?.value).toBe("A");
    for (const { key } of RULE_ENTRIES) {
      await press(entry(page, key));
      expect(builtInToggle(page)).toBeNull();
      expect(builtInPanel(page)).toBeNull();
      expect(page.querySelector("[aria-controls='rules-builtin']")).toBeNull();
      expect(editor(page)).not.toBeNull();
    }
    // The editor works as before.
    await press(entry(page, "all"));
    await type(page, "B");
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", all: "B" }]);
  });

  it("are left out for a block the host tells no text for, and kept as they were for the rest", async () => {
    const host = rulesHost({ all: "", roles: [] }, { builtIn: BUILT_IN });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await press(builtInToggle(page));
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.all);

    // Not named by the host, and named with nothing but space.
    for (const key of ["lead", "reviewer"]) {
      await press(entry(page, key));
      expect(builtInToggle(page)).toBeNull();
      expect(builtInPanel(page)).toBeNull();
      expect(editor(page)).not.toBeNull();
    }
    // Back on a block that has them: open, as it was left.
    await press(entry(page, "chief"));
    expect(builtInToggle(page)?.getAttribute("aria-expanded")).toBe("true");
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.roles[0]?.text);
  });
});

const recommend = (page: ParentNode) => page.querySelector<HTMLElement>(".rules-recommend");
const recommendConfirm = (page: ParentNode) => page.querySelector<HTMLElement>(".rules-recommend-confirm");
const useRecommended = (page: ParentNode) => button(page, USE);
/** What the offer says a press would do now, or has just done. */
const recommendSays = (page: ParentNode) => page.querySelector(".rules-recommend-state")?.textContent;
const keysWith = (page: ParentNode, flag: "dirty" | "filled") => [...page.querySelectorAll<HTMLElement>(`.rules-entry[data-${flag}="true"]`)].map((one) => one.dataset.key);
const ALREADY_RECOMMENDED = "Already using recommended rules.";

/** The text in a block's editor, by picking the block. */
async function textIn(page: ParentNode, key: string): Promise<string | undefined> {
  await press(entry(page, key));
  return editor(page)?.value;
}

describe("Software Engineering Best Practices, above the blocks", () => {
  it("says what it is in the approved words, with one button, and fills nothing unasked: not at a first open, not at the next", async () => {
    const host = rulesHost({ all: "", roles: [] });
    const page = await mount(<AppSettingsDialog key="local:1" bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);

    const offer = recommend(page);
    const heading = offer?.querySelector("h3");
    expect(heading?.textContent).toBe(HEADING);
    expect(offer?.getAttribute("aria-labelledby")).toBe(heading?.id);
    expect(offer?.querySelector(".dialog-help")?.textContent).toBe(HELP);
    // One button for the whole page, above the list and the editor, said with its help.
    const uses = [...page.querySelectorAll<HTMLButtonElement>("button")].filter((one) => one.textContent?.trim() === USE);
    expect(uses.length).toBe(1);
    const use = uses[0];
    expect(use?.closest(".rules-recommend")).toBe(offer);
    expect(use?.type).toBe("button");
    expect(use?.textContent).toBe(USE);
    expect(use?.disabled).toBe(false);
    // Described by its help and by what a press would do now, both of them there to be read.
    const described = use?.getAttribute("aria-describedby")?.split(" ") ?? [];
    expect(described).toEqual([offer?.querySelector(".dialog-help")?.id, offer?.querySelector(".rules-recommend-state")?.id]);
    expect(described.every((id) => id !== "" && page.querySelector(`#${id}`) !== null)).toBe(true);
    const blocks = page.querySelector(".rules-body");
    expect(offer?.closest("#settings-panel-rules")).not.toBeNull();
    expect(offer && blocks ? offer.compareDocumentPosition(blocks) & Node.DOCUMENT_POSITION_FOLLOWING : 0).toBeTruthy();
    expect(recommendSays(page)).toBe("Fills 10 empty fields.");

    const nothingFilled = async () => {
      expect(keysWith(page, "filled")).toEqual([]);
      expect(keysWith(page, "dirty")).toEqual([]);
      for (const { key } of RULE_ENTRIES) {
        expect(sizeOf(page, key)).toBe("empty");
        expect(await textIn(page, key)).toBe("");
      }
      expect(button(page, "Save")?.disabled).toBe(true);
      expect(page.querySelector(".settings-foot-status")?.textContent).toContain("No unsaved changes.");
      expect(page.querySelector("#settings-tab-rules")?.textContent).toBe("Global rules");
    };
    await nothingFilled();

    // Opened again, on the same host and on a new connection to it: read, and filled with nothing.
    await show(<AppSettingsDialog key="local:2" bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await nothingFilled();
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    const again = await mount(<AppSettingsDialog key="local:3" bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(keysWith(again, "filled")).toEqual([]);
    expect(keysWith(again, "dirty")).toEqual([]);
    expect(editor(again)?.value).toBe("");
    // The host was read three times and told nothing.
    expect(host.calls).toEqual([{ call: "globalRulesGet" }, { call: "globalRulesGet" }, { call: "globalRulesGet" }]);
    expect(host.rules()).toEqual({ all: "", roles: [] });
  });

  it("stages the 10 texts at one press as drafts to edit, shown before Save, and asks the host nothing", async () => {
    const host = rulesHost({ all: "", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    const asked = host.calls.length;
    expect(asked).toBe(1);

    await press(useRecommended(page));
    expect(recommendConfirm(page)).toBeNull();
    expect(host.calls.length).toBe(asked);
    expect(host.sets()).toEqual([]);
    expect(host.rules()).toEqual({ all: "", roles: [] });

    // Shown where every edit is: in the list, in the editor, at the tab and beside Save.
    expect(keysWith(page, "dirty")).toEqual([...TEN]);
    expect(keysWith(page, "filled")).toEqual([...TEN]);
    expect(editor(page)?.value).toBe(APPROVED.all);
    expect(sizeOf(page, "all")).toBe("1,044 / 2,500");
    expect(page.querySelector(".rules-meter-count")?.textContent).toBe("1,044 / 2,500 B");
    expect(entry(page, "chief")?.getAttribute("aria-label")).toBe("Chief: filled, 163 B of 2,500 B, edited, not saved");
    expect(entry(page, "chief")?.textContent).toContain("edited");
    expect(page.querySelector(".settings-foot-status")?.textContent).toContain("10 blocks edited, not saved yet.");
    expect(page.querySelector("#settings-tab-rules")?.textContent).toBe("Global rules10 unsaved");
    expect(button(page, "Save")?.disabled).toBe(false);
    expect(useRecommended(page)?.disabled).toBe(true);
    // Said by the offer too, to be heard, and never as a success: nothing is saved.
    const said = page.querySelector('.rules-recommend-state [role="status"]');
    expect(said?.textContent).toBe("Filled 10 empty fields as drafts, not saved yet.");
    expect(said?.getAttribute("data-tone")).toBe("pending");
    expect(recommendSays(page)).toBe("Filled 10 empty fields as drafts, not saved yet.");

    // Each block holds its own text and no more, in the one editor, to be typed over or put back.
    for (const key of TEN) {
      expect(await textIn(page, key)).toBe(APPROVED[key]);
      expect(editor(page)?.disabled).toBe(false);
      expect(button(page, "Revert to saved")).toBeTruthy();
      expect(button(page, "Clear block")?.disabled).toBe(false);
    }
    await press(entry(page, "chief"));
    await type(page, `${APPROVED.chief}\nAnd keep the board short.`);
    expect(editor(page)?.value).toBe(`${APPROVED.chief}\nAnd keep the board short.`);
    expect(sizeOf(page, "chief")).toBe("189 / 2,500");
    // Now Chief differs from recommended: the button is active again and says what it would replace.
    expect(useRecommended(page)?.disabled).toBe(false);
    expect(recommendSays(page)).toBe("Replaces 1 field with different text.");
    // Looked at, picked through and typed in: the host has heard of none of it.
    expect(host.calls.length).toBe(asked);
  });

  it("saves them through the one Save, as the texts alone: no heading, help, label or field name goes with them", async () => {
    const host = rulesHost({ all: "", roles: [] }, { notified: ["pantry/@chief"] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await press(useRecommended(page));
    await press(button(page, "Save"));

    expect(host.sets()).toEqual([{ call: "globalRulesSet", all: APPROVED.all, roles: NINE_ROLES }]);
    expect(rulesByKey(host.rules())).toEqual(APPROVED);
    const sent = JSON.stringify(host.sets());
    for (const words of [HEADING, HELP, USE, "Apply recommended"]) {
      expect(sent).not.toContain(words);
    }
    const texts = host.sets().flatMap((call) => (call.call === "globalRulesSet" ? [call.all ?? "", ...(call.roles ?? []).map((one) => one.text)] : []));
    expect(texts.length).toBe(10);
    for (const line of texts.flatMap((text) => text.split("\n"))) {
      expect(FIELD_NAMES).not.toContain(line.trim());
    }

    // Saved as any edit is: who was told, the host's text in the editor, nothing left to save or apply.
    expect(page.querySelector(".rules-saved")?.textContent).toContain("Saved 10 blocks.");
    expect([...page.querySelectorAll(".rules-seat")].map((seat) => seat.textContent)).toEqual(["pantry/@chief"]);
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(keysWith(page, "filled")).toEqual([...TEN]);
    expect(editor(page)?.value).toBe(APPROVED.all);
    expect(button(page, "Save")?.disabled).toBe(true);
    expect(useRecommended(page)?.disabled).toBe(true);
    expect(recommendSays(page)).toBe(ALREADY_RECOMMENDED);
  });

  it("asks inline before replacing existing saved or draft text, and overwrites differing drafts only on confirmation", async () => {
    const host = rulesHost({
      all: "",
      roles: [
        { role: "chief", text: "C, saved" },
        { role: "counsel", text: APPROVED.counsel },
        { role: "worker", text: "W, saved" },
      ],
    });
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => (closed += 1)} />);
    // An edit not saved yet.
    await press(entry(page, "lead"));
    await type(page, "L, typed and not saved");
    // Saved text cleared, the clear not saved yet (now empty).
    await press(entry(page, "worker"));
    await press(button(page, "Clear block"));
    expect(recommendSays(page)).toBe("Fills 7 empty fields and replaces 2 fields with different text.");

    const asked = host.calls.length;
    await press(useRecommended(page));
    expect(host.calls.length).toBe(asked);
    // Nothing overwritten before confirmation.
    expect(recommendConfirm(page)?.getAttribute("role")).toBe("alert");
    expect(recommendConfirm(page)?.textContent).toContain(
      "Replace existing text in 2 fields and fill 7 empty fields with recommended rules? Changes stay as drafts until you Save.",
    );
    expect(await textIn(page, "chief")).toBe("C, saved");
    expect(await textIn(page, "lead")).toBe("L, typed and not saved");
    expect(await textIn(page, "worker")).toBe("");
    expect(await textIn(page, "all")).toBe("");

    // Cancelling leaves everything untouched and returns focus to the button.
    await press(button(page, "Cancel"));
    expect(recommendConfirm(page)).toBeNull();
    expect(document.activeElement).toBe(useRecommended(page));
    expect(await textIn(page, "chief")).toBe("C, saved");
    expect(await textIn(page, "lead")).toBe("L, typed and not saved");

    // Pressing Escape inside the confirmation closes only the confirmation, never the dialog.
    await press(useRecommended(page));
    expect(recommendConfirm(page)).not.toBeNull();
    await act(async () => {
      recommendConfirm(page)?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    });
    expect(recommendConfirm(page)).toBeNull();
    expect(closed).toBe(0);
    expect(await textIn(page, "chief")).toBe("C, saved");

    // Typing while confirmation is open dismisses it so stale counts cannot be confirmed.
    await press(useRecommended(page));
    expect(recommendConfirm(page)).not.toBeNull();
    await press(entry(page, "lead"));
    await type(page, "L, edited again");
    expect(recommendConfirm(page)).toBeNull();

    // Confirming Replace stages all differing blocks as drafts, leaving the host untouched until Save.
    await press(useRecommended(page));
    expect(recommendConfirm(page)).not.toBeNull();
    await press(button(page, "Replace"));
    expect(recommendConfirm(page)).toBeNull();
    expect(host.calls.length).toBe(asked);
    expect(host.sets()).toEqual([]);
    expect(recommendSays(page)).toBe("Filled 7 empty fields and replaced 2 fields as drafts, not saved yet.");
    expect(useRecommended(page)?.disabled).toBe(true);
    // Counsel already matched saved on the host, so the other 9 are dirty drafts.
    expect(keysWith(page, "dirty")).toEqual(["all", "chief", "lead", "worker", "frontend", "architect", "reviewer", "tester", "designer"]);
    for (const key of TEN) {
      expect(await textIn(page, key)).toBe(APPROVED[key]);
    }

    // Reverting one block brings back its saved custom text and immediately re-enables the button.
    await press(entry(page, "chief"));
    await press(button(page, "Revert to saved"));
    expect(editor(page)?.value).toBe("C, saved");
    expect(useRecommended(page)?.disabled).toBe(false);
    expect(recommendSays(page)).toBe("Replaces 1 field with different text.");

    // Re-applying names the single block and stages it cleanly before Save.
    await press(useRecommended(page));
    expect(recommendConfirm(page)?.textContent).toContain("Replace existing text in Chief with recommended rules? Changes stay as drafts until you Save.");
    await press(button(page, "Replace"));
    expect(editor(page)?.value).toBe(APPROVED.chief);
    expect(useRecommended(page)?.disabled).toBe(true);

    // The one Save sends all 9 changed blocks; counsel was already identical on the host.
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([
      {
        call: "globalRulesSet",
        all: APPROVED.all,
        roles: approvedRoles("chief", "lead", "worker", "frontend", "architect", "reviewer", "tester", "designer"),
      },
    ]);
    expect(rulesByKey(host.rules())).toEqual(APPROVED);
    expect(useRecommended(page)?.disabled).toBe(true);
    expect(recommendSays(page)).toBe(ALREADY_RECOMMENDED);
  });

  it("re-enables when rules differ, refills empty blocks in one click, and restores unsaved edits over saved recommended rules", async () => {
    const host = rulesHost({ all: "", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await press(useRecommended(page));
    expect(useRecommended(page)?.disabled).toBe(true);
    await press(button(page, "Save"));
    expect(useRecommended(page)?.disabled).toBe(true);
    expect(recommendSays(page)).toBe(ALREADY_RECOMMENDED);

    // Trailing whitespace alone does not count as a difference.
    await press(entry(page, "all"));
    await type(page, `${APPROVED.all}  \n`);
    expect(useRecommended(page)?.disabled).toBe(true);

    // Real unsaved edit over saved recommended text re-enables the button and asks before replacing.
    await type(page, "Mine alone.");
    expect(useRecommended(page)?.disabled).toBe(false);
    expect(recommendSays(page)).toBe("Replaces 1 field with different text.");
    await press(useRecommended(page));
    expect(recommendConfirm(page)?.textContent).toContain("Replace existing text in All roles with recommended rules? Changes stay as drafts until you Save.");
    await press(button(page, "Replace"));
    // Restored to what is already saved on the host: no dirty blocks, no spurious "not saved yet".
    expect(editor(page)?.value).toBe(APPROVED.all);
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(button(page, "Save")?.disabled).toBe(true);
    expect(useRecommended(page)?.disabled).toBe(true);
    expect(recommendSays(page)).toBe("Restored 1 field to the saved recommended rules.");

    // Clearing a block makes it empty: pressing refills it in one click with no confirmation.
    await press(entry(page, "chief"));
    await press(button(page, "Clear block"));
    expect(editor(page)?.value).toBe("");
    expect(useRecommended(page)?.disabled).toBe(false);
    expect(recommendSays(page)).toBe("Fills 1 empty field.");
    await press(useRecommended(page));
    expect(recommendConfirm(page)).toBeNull();
    expect(editor(page)?.value).toBe(APPROVED.chief);
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(useRecommended(page)?.disabled).toBe(true);
    expect(recommendSays(page)).toBe("Restored 1 field to the saved recommended rules.");
  });

  it("keeps an edited rule as edited and a cleared rule empty over a save and reopen, and overwrites both when re-applied and confirmed", async () => {
    const host = rulesHost({ all: "", roles: [] });
    let page = await mount(<AppSettingsDialog key="local:1" bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await press(useRecommended(page));
    await press(entry(page, "chief"));
    await type(page, "Chief, as I want it.");
    await press(entry(page, "tester"));
    await press(button(page, "Clear block"));
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([
      {
        call: "globalRulesSet",
        all: APPROVED.all,
        roles: [{ role: "chief", text: "Chief, as I want it." }, ...approvedRoles("counsel", "lead", "worker", "frontend", "architect", "reviewer"), ...approvedRoles("designer")],
      },
    ]);

    // A new open on a new connection: read from the host, the edit kept, the cleared block empty.
    await show(<AppSettingsDialog key="local:2" bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(host.reads()).toBe(2);
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(await textIn(page, "chief")).toBe("Chief, as I want it.");
    expect(await textIn(page, "tester")).toBe("");
    expect(sizeOf(page, "tester")).toBe("empty");
    expect(await textIn(page, "all")).toBe(APPROVED.all);
    expect(host.sets().length).toBe(1);

    // Pressing again sees both differing blocks (1 empty + 1 custom), asks before replacing, then stages both.
    expect(useRecommended(page)?.disabled).toBe(false);
    expect(recommendSays(page)).toBe("Fills 1 empty field and replaces 1 field with different text.");
    await press(useRecommended(page));
    expect(recommendConfirm(page)?.textContent).toContain(
      "Replace existing text in Chief and fill 1 empty field with recommended rules? Changes stay as drafts until you Save.",
    );
    await press(button(page, "Replace"));
    expect(keysWith(page, "dirty")).toEqual(["chief", "tester"]);
    expect(await textIn(page, "chief")).toBe(APPROVED.chief);
    expect(await textIn(page, "tester")).toBe(APPROVED.tester);
    expect(host.sets().length).toBe(1);
    await press(button(page, "Save"));
    expect(host.sets()[1]).toEqual({ call: "globalRulesSet", roles: approvedRoles("chief", "tester") });

    // Saved text cleared and saved: empty over a close and a fresh open, on the page and on the host.
    await press(entry(page, "all"));
    await press(button(page, "Clear block"));
    await press(button(page, "Save"));
    expect(host.sets()[2]).toEqual({ call: "globalRulesSet", all: "" });
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    page = await mount(<AppSettingsDialog key="local:3" bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(editor(page)?.value).toBe("");
    expect(entry(page, "all")?.dataset.filled).toBeUndefined();
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(host.rules().all).toBe("");
    expect(host.sets().length).toBe(3);
    expect(recommendSays(page)).toBe("Fills 1 empty field.");
  });

  it("is gone with a discard or a close without Save: the host is told nothing", async () => {
    const host = rulesHost({ all: "", roles: [{ role: "chief", text: "C, saved" }] });
    let closed = 0;
    let page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => (closed += 1)} />);
    await press(useRecommended(page));
    await press(button(page, "Replace"));
    expect(keysWith(page, "dirty").length).toBe(10);

    // Closing asks, as for anything typed and not saved.
    await press(button(page, "Close"));
    expect(closed).toBe(0);
    expect(page.querySelector(".settings-leave")?.textContent).toContain("10 global rules blocks are edited and not saved.");
    await press(button(page, "Discard and close"));
    expect(closed).toBe(1);
    expect(host.sets()).toEqual([]);

    // Taken down without a Save, and opened again: nothing staged is left, here or on the host.
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => (closed += 1)} />);
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(keysWith(page, "filled")).toEqual(["chief"]);
    expect(editor(page)?.value).toBe("");
    expect(host.calls).toEqual([{ call: "globalRulesGet" }, { call: "globalRulesGet" }]);
    expect(host.rules()).toEqual({ all: "", roles: [{ role: "chief", text: "C, saved" }] });
  });

  it("cannot be pressed while the rules are read or saved, where they could not be read, or when all blocks already match", async () => {
    const host = rulesHost({ all: "", roles: [] });
    const read = host.hold("globalRulesGet");
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    // Being read: said what it is, with nothing to press and nothing claimed.
    expect(recommend(page)?.querySelector("h3")?.textContent).toBe(HEADING);
    expect(useRecommended(page)?.disabled).toBe(true);
    expect(recommendSays(page)).toBe("");
    await act(async () => {
      read();
    });
    await settle();
    expect(useRecommended(page)?.disabled).toBe(false);

    // A save on its way: not while the host has not answered.
    await type(page, "A rule of mine.");
    const answer = host.hold("globalRulesSet");
    await press(button(page, "Save"));
    expect(useRecommended(page)?.disabled).toBe(true);
    await act(async () => {
      answer();
    });
    await settle();
    expect(useRecommended(page)?.disabled).toBe(false);
    expect(recommendSays(page)).toBe("Fills 9 empty fields and replaces 1 field with different text.");

    // Every block holds text, but one differs from recommended: button stays enabled!
    const custom = rulesHost({ all: "Mine.", roles: NINE_ROLES });
    await show(<AppSettingsDialog key="custom" bridge={custom.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(useRecommended(page)?.disabled).toBe(false);
    expect(recommendSays(page)).toBe("Replaces 1 field with different text.");
    expect(keysWith(page, "dirty")).toEqual([]);

    // Every block already matches recommended: button is disabled, and it says so.
    const matching = rulesHost({ all: APPROVED.all, roles: NINE_ROLES });
    await show(<AppSettingsDialog key="matching" bridge={matching.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(useRecommended(page)?.disabled).toBe(true);
    expect(recommendSays(page)).toBe(ALREADY_RECOMMENDED);
    expect(keysWith(page, "dirty")).toEqual([]);

    // Not read: nothing to press until it is.
    const failing = rulesHost({ all: "", roles: [] }, { refuseReads: 1 });
    await show(<AppSettingsDialog key="failing" bridge={failing.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(page.textContent).toContain("The global rules could not be read");
    expect(useRecommended(page)?.disabled).toBe(true);
    expect(recommendSays(page)).toBe("");
    await press(button(page, "Try again"));
    await settle();
    expect(useRecommended(page)?.disabled).toBe(false);

    // A host too old for global rules has no blocks to fill: the offer is not shown at all.
    await show(<AppSettingsDialog key="old" bridge={failing.bridge} hostLabel="Local" host={OLD_HOST} onClose={() => undefined} />);
    expect(page.textContent).toContain("too old for global rules");
    expect(recommend(page)).toBeNull();
    expect(useRecommended(page)).toBeUndefined();
    expect(page.textContent).not.toContain(HEADING);
  });

  it("holds a staged text to the host's limit as it holds a typed one", async () => {
    const host = rulesHost({ all: "", roles: [] }, { blockMaxBytes: 400 });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await press(useRecommended(page));
    // Only the block for all roles is larger than this host's 400 B: named, and nothing is saved until it fits.
    expect(keysWith(page, "dirty")).toEqual([...TEN]);
    expect(entry(page, "all")?.dataset.over).toBe("true");
    expect(page.querySelector(".rules-over-list")?.textContent).toContain("Over the limit: All roles");
    expect(button(page, "Save")?.disabled).toBe(true);
    await type(page, "- Favor simplicity, clarity and maintainability.");
    expect(button(page, "Save")?.disabled).toBe(false);
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", all: "- Favor simplicity, clarity and maintainability.", roles: NINE_ROLES }]);
  });

  it("leaves the built-in instructions as they are, including builtIn.all and per-role text, even after confirmed replace", async () => {
    const host = rulesHost({ all: "Mine.", roles: [] }, { builtIn: BUILT_IN });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    // Built-in instructions for all roles and for roles are read as before.
    expect(entry(page, "all")?.getAttribute("aria-current")).toBe("true");
    await press(builtInToggle(page));
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.all);
    expect(editor(page)?.value).toBe("Mine.");
    await press(entry(page, "chief"));
    expect(builtInToggle(page)?.getAttribute("aria-label")).toBe("Built-in instructions for Chief");
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.roles[0]?.text);

    // Confirmed replace overwrites editable drafts only, never built-in instructions.
    await press(useRecommended(page));
    await press(button(page, "Replace"));
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.roles[0]?.text);
    expect(editor(page)?.value).toBe(APPROVED.chief);
    expect(page.querySelector(".rules-meter-count")?.textContent).toBe("163 / 2,500 B");
    await press(entry(page, "worker"));
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.roles[1]?.text);
    expect(editor(page)?.value).toBe(APPROVED.worker);
    await press(entry(page, "all"));
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.all);
    expect(editor(page)?.value).toBe(APPROVED.all);

    // Saved, the built-in text stays intact and the saved block is the person's text alone.
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", all: APPROVED.all, roles: NINE_ROLES }]);
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.all);
    await press(entry(page, "chief"));
    expect(builtInToggle(page)?.getAttribute("aria-expanded")).toBe("true");
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.roles[0]?.text);
  });
});

// Architect and Advisor are one role: one block for both, wherever the host's rules come from.
const ARCH = "Design for the long run.\nKeep modules small.";
const ADV = "Weigh three options first — 比較する.";
const ROLE = "Architect / Advisor";
const banner = (page: ParentNode) => page.querySelector<HTMLElement>(".rules-conflict-banner");
const resolver = (page: ParentNode) => page.querySelector<HTMLElement>(".rules-conflict");
const original = (page: ParentNode, whose: "architect" | "advisor") => page.querySelector<HTMLElement>(`.rules-original[data-original="${whose}"]`);
const pick = (page: ParentNode, label: string) =>
  [...page.querySelectorAll<HTMLLabelElement>(".rules-conflict-pick")].find((one) => one.querySelector(".rules-conflict-pick-label")?.textContent === label)?.querySelector<HTMLInputElement>("input");
const resolveButton = (page: ParentNode) => resolver(page)?.querySelector<HTMLButtonElement>(".rules-editor-foot button");
const replacementArea = (page: ParentNode) => page.querySelector<HTMLTextAreaElement>(".rules-replacement");
const clearConfirm = (page: ParentNode) => resolver(page)?.querySelector<HTMLElement>(".rules-recommend-confirm") ?? null;
const archiveToggle = (page: ParentNode) => page.querySelector<HTMLButtonElement>('button[aria-label="Earlier Architect and Advisor rules, kept read-only"]');
const archivePanel = (page: ParentNode) => page.querySelector<HTMLElement>(".rules-archive");
const conflicted = (more: GlobalRules["roles"] = [], opts: Parameters<typeof rulesHost>[1] = {}) =>
  rulesHost({ all: "", roles: [{ role: "architect", text: ARCH }, { role: "advisor", text: ADV }, ...more] }, opts);
async function typeReplacement(page: ParentNode, text: string): Promise<void> {
  const area = replacementArea(page);
  expect(area).not.toBeNull();
  await act(async () => {
    if (area) {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(area, text);
      area.dispatchEvent(new Event("input", { bubbles: true }));
    }
  });
}

describe("Architect / Advisor rules: one block, whichever word the host keeps them under", () => {
  it("shows an Advisor text kept alone in the one block, says whose it is, and keeps it under the role once that block is saved", async () => {
    const host = rulesHost({ all: "", roles: [{ role: "advisor", text: ADV }, { role: "chief", text: "C" }] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    // No block, tab or preset of an Advisor's own; nothing to resolve.
    expect(entry(page, "advisor")).toBeNull();
    expect(banner(page)).toBeNull();
    expect(keysWith(page, "filled")).toEqual(["chief", "architect"]);
    expect(entry(page, "architect")?.getAttribute("aria-label")).toBe(`${ROLE}: filled, ${utf8Bytes(ADV)} B of 2,500 B`);
    await press(entry(page, "architect"));
    expect(resolver(page)).toBeNull();
    expect(editor(page)?.value).toBe(ADV);
    expect(editor(page)?.getAttribute("aria-label")).toBe(`Rules for ${ROLE}`);
    const origin = page.querySelector<HTMLElement>(".rules-origin");
    expect(origin?.getAttribute("role")).toBe("note");
    expect(origin?.textContent).toBe(
      `From AdvisorThese are the rules you wrote for the Advisor. Architect and Advisor are one role now, so every ${ROLE} is given them. They are kept under ${ROLE} once you change this block and save it.`,
    );
    expect(origin?.querySelector("button, input, select, textarea")).toBeNull();
    // Read, and not an edit: nothing is unsaved, and nothing was sent.
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(button(page, "Save")?.disabled).toBe(true);

    // A save of another block leaves the Advisor text where the host keeps it.
    await press(entry(page, "chief"));
    await type(page, "C2");
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", roles: [{ role: "chief", text: "C2" }] }]);
    expect(host.rules().roles).toContainEqual({ role: "advisor", text: ADV });
    await press(entry(page, "architect"));
    expect(page.querySelector(".rules-origin")).not.toBeNull();

    // This block changed and saved: sent under `architect`, and from then on the role's own.
    await type(page, `${ADV}\nAnd say which you would pick.`);
    await press(button(page, "Save"));
    expect(host.sets().at(-1)).toEqual({ call: "globalRulesSet", roles: [{ role: "architect", text: `${ADV}\nAnd say which you would pick.` }] });
    expect(host.rules().roles.map((one) => one.role).sort()).toEqual(["architect", "chief"]);
    expect(page.querySelector(".rules-origin")).toBeNull();
    expect(editor(page)?.value).toBe(`${ADV}\nAnd say which you would pick.`);
  });

  it("says a conflict first on the page and in the list, and shows both originals with their sizes, read-only, with nothing chosen", async () => {
    const host = conflicted([{ role: "chief", text: "C" }]);
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    // Said at the top whichever block is shown, with the one press that shows it.
    expect(banner(page)?.getAttribute("role")).toBe("alert");
    expect(banner(page)?.textContent).toBe(
      `${ROLE} rules need your choice. This host holds different rules for Architect and for Advisor, which are one role now. New ${ROLE} tasks wait until you choose which to keep.Review`,
    );
    expect(banner(page)?.compareDocumentPosition(recommend(page)!)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    const inList = entry(page, "architect");
    expect(inList?.dataset.conflict).toBe("true");
    expect(inList?.getAttribute("aria-label")).toBe(`${ROLE}: Architect and Advisor rules conflict, needs your choice`);
    expect(inList?.querySelector(".rules-entry-conflict")?.textContent).toBe("conflict");
    // Neither original is the block's text until one is chosen: it is not filled, edited or counted.
    expect(keysWith(page, "filled")).toEqual(["chief"]);
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(resolver(page)).toBeNull();

    await press(button(banner(page)!, "Review"));
    expect(inList?.getAttribute("aria-current")).toBe("true");
    expect(button(banner(page)!, "Review")).toBeUndefined();
    const panel = resolver(page)!;
    expect(panel.querySelector("h3")?.textContent).toBe(`${ROLE} Conflict`);
    // Both originals, character for character, each with its size in bytes; reached by keyboard, and typed in by nothing.
    for (const [whose, title, text] of [["architect", "Architect rules", ARCH], ["advisor", "Advisor rules", ADV]] as const) {
      const one = original(page, whose)!;
      expect(one.querySelector(".rules-original-head")?.textContent).toBe(`${title} ${utf8Bytes(text)} B`);
      const body = one.querySelector<HTMLElement>(".rules-original-text")!;
      expect(body.textContent).toBe(text);
      expect(body.getAttribute("role")).toBe("region");
      expect(body.getAttribute("aria-label")).toBe(`${title}, read-only, ${utf8Bytes(text)} B`);
      expect(body.tabIndex).toBe(0);
      expect(one.querySelector("textarea, input, button, [contenteditable]")).toBeNull();
    }
    expect(utf8Bytes(ADV)).toBeGreaterThan(ADV.length);
    expect(panel.querySelector("textarea")).toBeNull();

    // The four choices, by their names, in one group; none made for the person.
    const picks = [...panel.querySelectorAll(".rules-conflict-pick")];
    expect(panel.querySelector("fieldset.rules-conflict-picks legend")?.textContent).toBe("Resolve as");
    expect(picks.map((one) => one.querySelector(".rules-conflict-pick-label")?.textContent)).toEqual([
      "Keep Architect rules",
      "Keep Advisor rules",
      "Write replacement text",
      `Clear ${ROLE} rules`,
    ]);
    const radios = picks.map((one) => one.querySelector<HTMLInputElement>("input")!);
    expect(radios.every((one) => one.type === "radio" && !one.checked)).toBe(true);
    expect(new Set(radios.map((one) => one.name)).size).toBe(1);
    expect(resolveButton(page)?.textContent).toBe("Resolve conflict");
    expect(resolveButton(page)?.disabled).toBe(true);
    expect(panel.querySelector(".rules-editor-foot .dialog-note")?.textContent).toBe("Nothing is chosen for you: pick one of the four.");
    // The press keeps a row of its own under the texts and choices, which alone scroll.
    expect(panel.querySelector(".rules-editor")?.contains(resolveButton(page) ?? null)).toBe(false);
    expect(host.calls).toEqual([{ call: "globalRulesGet" }]);
  });

  it("keeps every other block editable and saved while the conflict stands", async () => {
    const host = conflicted([{ role: "chief", text: "C" }]);
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await press(entry(page, "chief"));
    expect(editor(page)?.disabled).toBe(false);
    await type(page, "C, edited");
    await press(entry(page, "all"));
    await type(page, "For everyone.");
    expect(keysWith(page, "dirty")).toEqual(["all", "chief"]);
    expect(button(page, "Save")?.disabled).toBe(false);
    await press(button(page, "Save"));
    // Sent without a word of the Architect / Advisor block, and so not refused.
    expect(host.sets()).toEqual([{ call: "globalRulesSet", all: "For everyone.", roles: [{ role: "chief", text: "C, edited" }] }]);
    expect(page.querySelector(".rules-saved")?.textContent).toContain("Saved 2 blocks.");
    expect(page.querySelector(".dialog-refusal")).toBeNull();
    // The conflict is as it was, on the page and on the host.
    expect(banner(page)).not.toBeNull();
    expect(entry(page, "architect")?.dataset.conflict).toBe("true");
    expect(host.rules().roles).toEqual(expect.arrayContaining([{ role: "architect", text: ARCH }, { role: "advisor", text: ADV }]));
    expect(host.resolves()).toEqual([]);
  });

  it.each([
    ["Keep Architect rules", { kind: "keepArchitect" }, ARCH, `Resolved: every ${ROLE} is given the Architect rules.`],
    ["Keep Advisor rules", { kind: "keepAdvisor" }, ADV, `Resolved: every ${ROLE} is given the Advisor rules.`],
  ] as const)("resolves with %s: sent for the pair shown, and the block is that text from then on", async (label, choice, text, said) => {
    const host = conflicted([], { notified: ["pantry/@chief"] });
    const token = host.view().architectConflict!.token;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    // A draft elsewhere, to see that resolving is no Save and loses none.
    await press(entry(page, "chief"));
    await type(page, "C, typed");
    await press(entry(page, "architect"));
    await press(pick(page, label));
    expect(resolveButton(page)?.textContent).toBe(label);
    expect(resolveButton(page)?.disabled).toBe(false);
    await press(resolveButton(page));
    expect(host.resolves()).toEqual([{ call: "globalRulesResolve", choice, expected_token: token }]);
    expect(host.sets()).toEqual([]);
    // Resolved: no banner, no mark, and the block's own editor on the text kept.
    expect(banner(page)).toBeNull();
    expect(resolver(page)).toBeNull();
    expect(entry(page, "architect")?.dataset.conflict).toBeUndefined();
    expect(entry(page, "architect")?.dataset.filled).toBe("true");
    expect(editor(page)?.value).toBe(text);
    expect(host.rules().roles).toEqual([{ role: "architect", text }]);
    const status = page.querySelector(".rules-saved");
    expect(status?.getAttribute("role")).toBe("status");
    expect(status?.textContent).toBe(`${said} Told to re-read their role brief: pantry/@chief`);
    // What was typed in another block is still typed, and still to be saved.
    expect(keysWith(page, "dirty")).toEqual(["chief"]);
    expect(await textIn(page, "chief")).toBe("C, typed");
    expect(button(page, "Save")?.disabled).toBe(false);
  });

  it("resolves with a replacement text held to the host's limit, never empty, and sent as the host will keep it", async () => {
    const host = conflicted();
    const token = host.view().architectConflict!.token;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await press(entry(page, "architect"));
    expect(replacementArea(page)).toBeNull();
    await press(pick(page, "Write replacement text"));
    const area = replacementArea(page)!;
    expect(area.getAttribute("aria-label")).toBe(`Replacement rules for ${ROLE}`);
    // Empty: nothing to send, and the way to no rules is said.
    expect(resolveButton(page)?.disabled).toBe(true);
    expect(resolver(page)?.querySelector(".rules-editor-foot .dialog-note")?.textContent).toBe(
      `Write the replacement text first. To give the role no rules, choose Clear ${ROLE} rules.`,
    );
    await typeReplacement(page, "  \n");
    expect(resolveButton(page)?.disabled).toBe(true);

    // One byte over 2,500: said, marked, and not sent.
    await typeReplacement(page, "é".repeat(1250) + "x");
    expect(page.querySelector(".rules-replacement-meter .rules-meter-count")?.textContent).toBe("2,501 B of 2,500 B");
    expect(area.getAttribute("aria-invalid")).toBe("true");
    const over = resolver(page)?.querySelector<HTMLElement>(".rules-editor-foot .dialog-refusal");
    expect(over?.getAttribute("role")).toBe("alert");
    expect(over?.textContent).toBe("2,501 B is 1 B over the limit of 2,500 B. Shorten the replacement to resolve.");
    expect(area.getAttribute("aria-describedby")).toBe(over?.id);
    expect(resolveButton(page)?.disabled).toBe(true);
    // Typed and not sent, it is counted and asked about at a close like any edit, and Save has no part in it.
    expect(rulesTab(page)?.textContent).toBe("Global rules1 unsaved");
    expect(page.querySelector(".settings-foot-status .dialog-note")?.textContent).toBe(`A replacement for ${ROLE} is written and not sent yet.`);
    expect(button(page, "Save")?.disabled).toBe(true);

    // Exactly at the limit it goes; here a shorter one, sent as the host keeps a block: its edges trimmed, its line ends `\n`.
    await typeReplacement(page, "é".repeat(1250));
    expect(area.getAttribute("aria-invalid")).toBeNull();
    expect(resolveButton(page)?.disabled).toBe(false);
    await typeReplacement(page, "\n\nOne text for both.\r\nWeigh, then design.  \n\n");
    await press(resolveButton(page));
    expect(host.resolves()).toEqual([
      { call: "globalRulesResolve", choice: { kind: "replace", text: "One text for both.\nWeigh, then design." }, expected_token: token },
    ]);
    expect(host.rules().roles).toEqual([{ role: "architect", text: "One text for both.\nWeigh, then design." }]);
    expect(resolver(page)).toBeNull();
    expect(editor(page)?.value).toBe("One text for both.\nWeigh, then design.");
    expect(page.querySelector(".rules-saved")?.textContent).toBe(
      `Resolved: every ${ROLE} is given your replacement text. No running Chief, Lead or Counsel needed a note.`,
    );
    expect(rulesTab(page)?.textContent).toBe("Global rules");
  });

  it("clears only after it is asked about once more, and Esc or Cancel there closes the question alone", async () => {
    const host = conflicted();
    const token = host.view().architectConflict!.token;
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => (closed += 1)} />);
    await press(entry(page, "architect"));
    await press(pick(page, `Clear ${ROLE} rules`));
    expect(resolveButton(page)?.textContent).toBe(`Clear ${ROLE} rules`);
    expect(resolveButton(page)?.classList.contains("danger-button")).toBe(true);
    await press(resolveButton(page));
    // Asked, in the dialog, and nothing sent.
    expect(clearConfirm(page)?.getAttribute("role")).toBe("alert");
    expect(clearConfirm(page)?.textContent).toBe(
      `Clear the ${ROLE} rules? The role has no rules of its own until you write some. Both texts stay readable here, and neither is put back by itself.CancelClear rules`,
    );
    expect(host.resolves()).toEqual([]);
    await press(button(clearConfirm(page)!, "Cancel"));
    expect(clearConfirm(page)).toBeNull();
    expect(document.activeElement).toBe(resolveButton(page));
    await press(resolveButton(page));
    await act(async () => {
      clearConfirm(page)?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    });
    expect(clearConfirm(page)).toBeNull();
    expect(closed).toBe(0);
    // Another choice picked takes the question back with it.
    await press(resolveButton(page));
    await press(pick(page, "Keep Advisor rules"));
    expect(clearConfirm(page)).toBeNull();
    expect(host.resolves()).toEqual([]);

    await press(pick(page, `Clear ${ROLE} rules`));
    await press(resolveButton(page));
    await press(button(clearConfirm(page)!, "Clear rules"));
    expect(host.resolves()).toEqual([{ call: "globalRulesResolve", choice: { kind: "clear" }, expected_token: token }]);
    expect(host.rules().roles).toEqual([]);
    // Cleared: the block is empty and stays so; both originals are kept to read, and are no text of it.
    expect(resolver(page)).toBeNull();
    expect(editor(page)?.value).toBe("");
    expect(entry(page, "architect")?.dataset.filled).toBeUndefined();
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(page.querySelector(".rules-saved")?.textContent).toContain(`Resolved: the ${ROLE} rules are cleared.`);
    expect(archiveToggle(page)).not.toBeNull();
    expect(host.sets()).toEqual([]);
  });

  it("is refused in the host's words when the pair changed elsewhere, keeps what was typed, and resolves the pair read again", async () => {
    const host = conflicted([{ role: "chief", text: "C" }]);
    const first = host.view().architectConflict!.token;
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => (closed += 1)} />);
    await press(entry(page, "chief"));
    await type(page, "C, typed");
    await press(entry(page, "architect"));
    await press(pick(page, "Write replacement text"));
    await typeReplacement(page, "Mine.");
    // Another window changes the Advisor text before this one resolves.
    host.put("advisor", "Changed elsewhere.");
    await press(pick(page, "Keep Advisor rules"));
    await press(resolveButton(page));
    expect(host.resolves()).toEqual([{ call: "globalRulesResolve", choice: { kind: "keepAdvisor" }, expected_token: first }]);
    const refusal = resolver(page)?.querySelector<HTMLElement>(".rules-conflict-refused .dialog-refusal");
    expect(refusal?.getAttribute("role")).toBe("alert");
    expect(refusal?.textContent).toBe(`Not resolved: ${CONFLICT_STALE}`);
    // Nothing is resolved, here or on the host, and nothing typed is lost.
    expect(banner(page)).not.toBeNull();
    expect(host.rules().roles).toEqual(expect.arrayContaining([{ role: "architect", text: ARCH }, { role: "advisor", text: "Changed elsewhere." }]));
    expect(original(page, "advisor")?.querySelector(".rules-original-text")?.textContent).toBe(ADV);
    expect(keysWith(page, "dirty")).toEqual(["chief"]);
    // A refusal is not closed over: the dialog stays for it.
    await press(button(page, "Close"));
    expect(closed).toBe(0);
    await press(button(page, "Keep editing"));

    await press(button(resolver(page)!, "Read the rules again"));
    await settle();
    expect(host.reads()).toBe(2);
    expect(resolver(page)?.querySelector(".rules-conflict-refused")).toBeNull();
    expect(original(page, "advisor")?.querySelector(".rules-original-text")?.textContent).toBe("Changed elsewhere.");
    expect(original(page, "advisor")?.querySelector(".rules-original-head")?.textContent).toBe("Advisor rules 18 B");
    expect(await textIn(page, "chief")).toBe("C, typed");
    await press(entry(page, "architect"));
    await press(pick(page, "Write replacement text"));
    expect(replacementArea(page)?.value).toBe("Mine.");
    // The pair now shown is the pair resolved.
    const second = host.view().architectConflict!.token;
    expect(second).not.toBe(first);
    await press(pick(page, "Keep Advisor rules"));
    await press(resolveButton(page));
    expect(host.resolves().at(-1)).toEqual({ call: "globalRulesResolve", choice: { kind: "keepAdvisor" }, expected_token: second });
    expect(host.rules().roles).toEqual(expect.arrayContaining([{ role: "architect", text: "Changed elsewhere." }]));
    expect(banner(page)).toBeNull();
  });

  it("says so when the conflict was already resolved elsewhere, and shows the rules as they are on reading again", async () => {
    const host = conflicted();
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await press(entry(page, "architect"));
    host.put("advisor", "");
    await press(pick(page, "Keep Architect rules"));
    await press(resolveButton(page));
    expect(resolver(page)?.querySelector(".rules-conflict-refused .dialog-refusal")?.textContent).toBe(`Not resolved: ${CONFLICT_NONE}`);
    await press(button(resolver(page)!, "Read the rules again"));
    await settle();
    expect(banner(page)).toBeNull();
    expect(resolver(page)).toBeNull();
    expect(await textIn(page, "architect")).toBe(ARCH);
  });

  it("is never filled, replaced or dismissed by Use recommended rules, nor by the Save after it", async () => {
    const host = conflicted([{ role: "chief", text: "C, saved" }]);
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    // Said before the press: nine other blocks, and this one left as it is.
    expect(recommend(page)?.querySelector(".rules-recommend-state")?.textContent).toBe(
      `Fills 8 empty fields and replaces 1 field with different text.Leaves ${ROLE} as it is, until its conflict is resolved.`,
    );
    await press(useRecommended(page));
    expect(recommendConfirm(page)?.textContent).toContain("Replace existing text in Chief and fill 8 empty fields with recommended rules?");
    await press(button(page, "Replace"));
    const rest = TEN.filter((key) => key !== "architect");
    expect(keysWith(page, "dirty")).toEqual(rest);
    expect(useRecommended(page)?.disabled).toBe(true);
    // The conflict is where it was: both originals shown, nothing chosen, nothing sent.
    expect(banner(page)).not.toBeNull();
    expect(entry(page, "architect")?.dataset.conflict).toBe("true");
    await press(entry(page, "architect"));
    expect(original(page, "architect")?.querySelector(".rules-original-text")?.textContent).toBe(ARCH);
    expect(original(page, "advisor")?.querySelector(".rules-original-text")?.textContent).toBe(ADV);
    expect([...resolver(page)!.querySelectorAll<HTMLInputElement>("input[type=radio]")].some((one) => one.checked)).toBe(false);
    expect(host.calls).toEqual([{ call: "globalRulesGet" }]);

    await press(button(page, "Save"));
    expect(host.sets()).toEqual([
      { call: "globalRulesSet", all: APPROVED.all, roles: approvedRoles("chief", "counsel", "lead", "worker", "frontend", "reviewer", "tester", "designer") },
    ]);
    expect(page.querySelector(".rules-saved")?.textContent).toContain("Saved 9 blocks.");
    expect(host.resolves()).toEqual([]);
    expect(host.rules().roles).toEqual(expect.arrayContaining([{ role: "architect", text: ARCH }, { role: "advisor", text: ADV }]));
    expect(host.view().architectConflict).toBeDefined();
    expect(banner(page)).not.toBeNull();
    expect(resolver(page)).not.toBeNull();
    // With all the rest as recommended there is nothing more to use: the block in conflict is not offered.
    expect(useRecommended(page)?.disabled).toBe(true);
  });

  it("waits for a resolve already sent before it closes, with nothing else to press meanwhile", async () => {
    const host = conflicted();
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => (closed += 1)} />);
    await press(entry(page, "all"));
    await type(page, "For everyone.");
    await press(entry(page, "architect"));
    await press(pick(page, "Keep Architect rules"));
    const answer = host.hold("globalRulesResolve");
    await press(resolveButton(page));
    expect(resolveButton(page)?.textContent).toBe("Resolving…");
    expect(resolveButton(page)?.disabled).toBe(true);
    expect(resolver(page)?.querySelector<HTMLFieldSetElement>("fieldset.rules-conflict-picks")?.disabled).toBe(true);
    // The one Save keeps its name, and waits: one call to the host at a time.
    expect(button(page, "Save")?.disabled).toBe(true);
    expect(useRecommended(page)?.disabled).toBe(true);
    await press(button(page, "Close"));
    expect(closed).toBe(0);
    expect(button(page, "Discard and close")).toBeUndefined();
    await act(async () => {
      answer();
    });
    await settle();
    // Resolved; the block typed in before is still unsaved, and is asked about.
    expect(host.rules().roles).toEqual([{ role: "architect", text: ARCH }]);
    expect(closed).toBe(0);
    expect(page.querySelector(".settings-leave")?.textContent).toContain("1 global rules block is edited and not saved.");
  });
});

describe("the earlier Architect and Advisor rules, after their conflict was resolved", () => {
  const ARCHIVE: RoleRulesArchive = { resolvedAtMs: RESOLVED_AT, architect: ARCH, advisor: ADV };

  it("are folded above the block's editor, and open on both originals with when they were resolved, read-only", async () => {
    const host = rulesHost({ all: "", roles: [{ role: "architect", text: "Kept." }] }, { archive: ARCHIVE });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    // The block's alone: no other block shows them.
    expect(archiveToggle(page)).toBeNull();
    await press(entry(page, "architect"));
    const toggle = archiveToggle(page)!;
    expect(toggle.textContent).toBe("Earlier Architect and Advisor rules");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(toggle.getAttribute("aria-controls")).toBe(archivePanel(page)?.id);
    expect(archivePanel(page)?.hidden).toBe(true);
    expect(archivePanel(page)?.textContent).toBe("");
    expect(editor(page)?.value).toBe("Kept.");

    await press(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    const panel = archivePanel(page)!;
    expect(panel.hidden).toBe(false);
    expect(panel.querySelector(".rules-builtin-note")?.textContent).toBe(
      `Read-onlyKept as they were when their conflict was resolved on ${formatLocalTime(RESOLVED_AT)}. Neither is in use, and neither is put back by itself.`,
    );
    expect(panel.querySelector("time")?.getAttribute("datetime")).toBe(new Date(RESOLVED_AT).toISOString());
    for (const [whose, title, text] of [["architect", "Architect rules", ARCH], ["advisor", "Advisor rules", ADV]] as const) {
      const one = panel.querySelector<HTMLElement>(`.rules-original[data-original="${whose}"]`)!;
      expect(one.querySelector(".rules-original-head")?.textContent).toBe(`${title} ${utf8Bytes(text)} B`);
      expect(one.querySelector(".rules-original-text")?.textContent).toBe(text);
      expect(one.querySelector<HTMLElement>(".rules-original-text")?.tabIndex).toBe(0);
    }
    // To read: nothing in it is typed in, chosen or pressed, and none of it is a draft.
    expect(panel.querySelector("textarea, input, select, button, [contenteditable]")).toBeNull();
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(editor(page)?.value).toBe("Kept.");
    expect(page.querySelector(".rules-meter-count")?.textContent).toBe("5 / 2,500 B");
    await press(toggle);
    expect(archivePanel(page)?.hidden).toBe(true);
    expect(host.calls).toEqual([{ call: "globalRulesGet" }]);
  });

  it("are never put back in use after a clear: the block stays empty through reads, edits of other blocks and saves", async () => {
    const host = rulesHost({ all: "", roles: [] }, { archive: ARCHIVE });
    let page = await mount(<AppSettingsDialog key="one" bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(banner(page)).toBeNull();
    expect(keysWith(page, "filled")).toEqual([]);
    await press(entry(page, "architect"));
    expect(editor(page)?.value).toBe("");
    expect(archiveToggle(page)).not.toBeNull();
    await press(entry(page, "chief"));
    await type(page, "C");
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", roles: [{ role: "chief", text: "C" }] }]);
    expect(host.rules().roles).toEqual([{ role: "chief", text: "C" }]);
    // Opened again: empty still, with the originals still there to read.
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    page = await mount(<AppSettingsDialog key="two" bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(keysWith(page, "filled")).toEqual(["chief"]);
    expect(await textIn(page, "architect")).toBe("");
    await press(archiveToggle(page));
    expect(archivePanel(page)?.querySelector('.rules-original[data-original="architect"] .rules-original-text')?.textContent).toBe(ARCH);
  });
});

const zeewin2: MachineProfile = {
  id: "zeewin2",
  label: "Windows Box",
  sshTarget: "gab@zeewin2",
  runMode: "user",
  lastHostId: "host-win-1",
  lastOs: "windows",
  lastArch: "x86_64",
  lastSeenMs: Date.now() - 5000,
};

/** The two calls of the machines registry the window makes here. */
function machinesAt(start: Pick<MachinesState, "activeMachineId" | "connectionGen">, onSelect?: (machineId: string) => void): MachinesApi {
  let state: MachinesState = { ...start, appVersion: "4.0.0-alpha.27", minProtocol: 23, maxProtocol: 23, machines: [zeewin2] };
  const api: Pick<MachinesApi, "list" | "select"> = {
    list: async () => state,
    select: async (machineId) => {
      onSelect?.(machineId);
      state = { ...state, activeMachineId: machineId, connectionGen: state.connectionGen + 1 };
      return state;
    },
  };
  return api as MachinesApi;
}

/** A link in one state (the same object each time it is asked), to a host that answers `request`. */
function linkIn(state: LinkState, request: (req: HostRequest) => Promise<HostResponse>): Link {
  return { state: () => state, onState: () => () => undefined, onEvent: () => () => undefined, request };
}

const connected = (host: HostIdentityInfo | undefined = NEW_HOST): LinkState => ({ kind: "connected", hostVersion: "4.0.0-alpha.27", since: 1, ...(host ? { host } : {}) });
const gear = (page: ParentNode) => page.querySelector<HTMLButtonElement>('button[aria-label="Settings"]');

describe("the Settings gear in the top bar", () => {
  it("is enabled with no project open while a host is connected, and opens Settings on that host", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<App link={linkIn(connected(), host.request)} />);
    expect(page.textContent).toContain("None yet. Start one with New project.");
    expect(gear(page)?.getAttribute("title")).toBe("Settings");
    expect(gear(page)?.closest(".command-bar")).not.toBeNull();
    expect(gear(page)?.disabled).toBe(false);
    expect(page.querySelector("dialog.app-settings")).toBeNull();

    await press(gear(page));
    await act(async () => {
      await Promise.resolve();
    });
    expect(page.querySelector("dialog.app-settings")).not.toBeNull();
    expect(page.querySelector(".settings-host")?.textContent).toBe("Host: Local");
    expect(page.querySelector("#settings-tab-rules")?.getAttribute("aria-selected")).toBe("true");
    expect(editor(page)?.value).toBe("A");
    expect(host.reads()).toBe(1);
  });

  it("is disabled while no host is connected", async () => {
    const host = rulesHost({ all: "", roles: [] });
    const page = await mount(<App link={linkIn({ kind: "connecting" }, host.request)} />);
    expect(gear(page)?.disabled).toBe(true);

    await show(<App link={linkIn({ kind: "noHost", why: "the host stopped", reason: "stopped" }, host.request)} />);
    expect(gear(page)?.disabled).toBe(true);
    await act(async () => {
      gear(page)?.click();
    });
    expect(page.querySelector("dialog.app-settings")).toBeNull();
  });

  it("shows the old-host message through the window when the connected host lacks global rules", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<App link={linkIn(connected(OLD_HOST), host.request)} />);
    await press(gear(page));
    await act(async () => {
      await Promise.resolve();
    });
    expect(page.querySelector("dialog.app-settings")?.textContent).toContain("This host is too old for global rules");
    expect(host.reads()).toBe(0);
  });

  it("keys Settings by the machine's connection: a new connection reads the host afresh and drops drafts", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const link = linkIn(connected(), host.request);
    const page = await mount(<App link={link} machines={machinesAt({ activeMachineId: "local", connectionGen: 1 })} />);
    await press(gear(page));
    await act(async () => {
      await Promise.resolve();
    });
    await type(page, "A draft");
    expect(entry(page, "all")?.dataset.dirty).toBe("true");
    const reads = host.reads();

    // The registry now tells of a new connection to the same machine.
    await show(<App link={link} machines={machinesAt({ activeMachineId: "local", connectionGen: 2 })} />);
    expect(page.querySelector("dialog.app-settings")).not.toBeNull();
    expect(host.reads()).toBe(reads + 1);
    expect(editor(page)?.value).toBe("A");
    expect(page.querySelectorAll('.rules-entry[data-dirty="true"]').length).toBe(0);
  });

  it("opens on Specs defaults from Project settings' link, where the app-wide specs settings now live", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const project = { slug: "pantry", name: "Pantry", dir: "/Users/demo/pantry", description: "", paused: false };
    const link = linkIn(connected(), async (req) => {
      if (req.op === "board" && req.call.call === "projectList") {
        return { kind: "board", reply: { reply: "projects", projects: [project] } };
      }
      if (req.op === "board" && req.call.call === "show") {
        return { kind: "board", reply: { reply: "board", board: { project, change: 1, members: [], tasks: [], unreadForYou: 0 } } };
      }
      return host.request(req);
    });
    const page = await mount(<App link={link} />);
    await act(async () => {
      await Promise.resolve();
    });
    await press(button(page, "Project settings"));
    await act(async () => {
      await Promise.resolve();
    });
    await press(button(page, "Edit specs defaults in Settings…"));
    await act(async () => {
      await Promise.resolve();
    });
    expect(page.querySelector("dialog.app-settings")).not.toBeNull();
    expect(page.querySelector("#settings-tab-specs")?.getAttribute("aria-selected")).toBe("true");
    expect(page.querySelector<HTMLElement>("#settings-panel-specs")?.hidden).toBe(false);
    expect(page.querySelector<HTMLElement>("#settings-panel-rules")?.hidden).toBe(true);
    expect(page.querySelector(".settings-host")?.textContent).toBe("Host: Local");
    // The project's own dialog made way for it, and no separate specs settings dialog is left.
    expect(page.querySelectorAll("dialog").length).toBe(1);
  });

  it("after a switch to another machine, opens on that machine's host", async () => {
    let active = "local";
    const local = rulesHost({ all: "Local rules", roles: [] });
    const remote = rulesHost({ all: "Remote rules", roles: [] });
    const link = linkIn(connected(), (req) => (active === "local" ? local.request(req) : remote.request(req)));
    const page = await mount(<App link={link} machines={machinesAt({ activeMachineId: "local", connectionGen: 1 }, (id) => (active = id))} />);
    await press(gear(page));
    await act(async () => {
      await Promise.resolve();
    });
    expect(page.querySelector(".settings-host")?.textContent).toBe("Host: Local");
    expect(editor(page)?.value).toBe("Local rules");
    await press(button(page, "Close"));
    expect(page.querySelector("dialog.app-settings")).toBeNull();

    await press(page.querySelector<HTMLButtonElement>(".machine-trigger"));
    await press([...page.querySelectorAll<HTMLButtonElement>(".machine-option")].find((one) => one.textContent?.includes("Windows Box")));
    await press(gear(page));
    await act(async () => {
      await Promise.resolve();
    });
    expect(page.querySelector(".settings-host")?.textContent).toBe("Host: Windows Box");
    expect(page.querySelector(".settings-host")?.getAttribute("data-remote")).toBe("true");
    expect(editor(page)?.value).toBe("Remote rules");
  });
});
