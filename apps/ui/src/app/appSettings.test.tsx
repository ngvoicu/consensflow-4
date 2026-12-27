// @vitest-environment jsdom
// Settings (the gear, GR-08/GR-09): reachable with no project open, keyed by machine and
// connection, says which host it edits, and holds Global rules (eleven blocks, one editor,
// one Save of what changed) beside Capabilities.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { GlobalRules } from "../bindings/GlobalRules";
import type { GlobalRulesView } from "../bindings/GlobalRulesView";
import type { HostCapabilitiesView } from "../bindings/HostCapabilitiesView";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { RoleRulesArchive } from "../bindings/RoleRulesArchive";
import type { Bridge } from "../host/bridge";
import type { HostIdentityInfo, Link, LinkState } from "../host/link";
import type { MachineProfile, MachinesApi, MachinesState } from "../host/machines";
import { App } from "./App";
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
const NEW_HOST = hostWith("fs-browse", "global-rules", "host-capabilities");
const OLD_HOST = hostWith("fs-browse");

/**
 * A host that keeps global rules as the real one does (a patch on what it holds, empty blocks
 * left out) and minimal host capabilities for cross-section switching tests. It can be slow to
 * answer a call (`hold`) or refuse one (`refuseNext`). Given `builtIn`, it tells its own built-in
 * instructions with the rules, at a read and at a save, as a host that has them does; without, it
 * leaves them out.
 *
 * Given `archive`, it also tells the backup of earlier Architect / Advisor rules that a one-time
 * legacy transition left on the host (`architectArchive`): on the wire, and no part of the window.
 */
function rulesHost(
  start: GlobalRules,
  opts: { blockMaxBytes?: number; notified?: string[]; refuseReads?: number; builtIn?: GlobalRules; archive?: RoleRulesArchive } = {},
) {
  const calls: BoardCall[] = [];
  let rules = start;
  const blockMaxBytes = opts.blockMaxBytes ?? 2500;
  const view = (): GlobalRulesView => ({
    rules,
    blockMaxBytes,
    ...(opts.builtIn ? { builtIn: opts.builtIn } : {}),
    ...(opts.archive ? { architectArchive: opts.archive } : {}),
  });
  const told = (): HostResponse => ({ kind: "board", reply: { reply: "globalRules", settings: view(), ...(opts.notified ? { notified: opts.notified } : {}) } });
  let capabilities: HostCapabilitiesView["settings"] = { browserUse: "native", computerUse: "native", revision: 0 };
  const capabilitiesView = (): HostCapabilitiesView => ({
    settings: capabilities,
    rows: [],
    hostPlatform: "macos/aarch64",
    isHeadless: false,
    authBrowserSupported: true,
  });
  let refuseReads = opts.refuseReads ?? 0;
  const held = new Map<BoardCall["call"] | "hostCapabilitiesSet", Promise<void>>();
  const refusals = new Map<BoardCall["call"] | "hostCapabilitiesSet", string>();
  const request = async (req: HostRequest): Promise<HostResponse> => {
    if (req.op === "hostCapabilitiesGet") {
      return { kind: "hostCapabilities", view: capabilitiesView() };
    }
    if (req.op === "hostCapabilitiesSet") {
      const gate = held.get("hostCapabilitiesSet");
      if (gate) await gate;
      const why = refusals.get("hostCapabilitiesSet");
      if (why !== undefined) {
        refusals.delete("hostCapabilitiesSet");
        return { kind: "error", code: "refused", message: why };
      }
      capabilities = {
        browserUse: req.browser_use ?? capabilities.browserUse,
        computerUse: req.computer_use ?? capabilities.computerUse,
        revision: capabilities.revision + 1,
      };
      return { kind: "hostCapabilities", view: capabilitiesView() };
    }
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
      const roles = new Map(rules.roles.map((one) => [one.role, one.text]));
      for (const one of call.roles ?? []) roles.set(one.role, one.text);
      rules = { all: call.all ?? rules.all, roles: [...roles].filter(([, text]) => text !== "").map(([role, text]) => ({ role, text })) };
      return told();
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
    reads: () => calls.filter((call) => call.call === "globalRulesGet").length,
    /** The calls of one kind sent so far. */
    sent: (kind: BoardCall["call"]) => calls.filter((call) => call.call === kind),
    /** What the host holds now. */
    rules: () => rules,
    /** What the host holds as capability choices now. */
    capabilities: () => capabilities,
    /** Holds back the host's answers to this call (sent, not applied) until the returned function is called. */
    hold: (kind: BoardCall["call"] | "hostCapabilitiesSet") => {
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
    refuseNext: (kind: BoardCall["call"] | "hostCapabilitiesSet", why: string) => void refusals.set(kind, why),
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

/** Lets the host's answers land. */
async function settle(): Promise<void> {
  await act(async () => {
    await new Promise((done) => setTimeout(done, 0));
  });
}

const capabilitiesTab = (page: ParentNode) => page.querySelector<HTMLButtonElement>("#settings-tab-capabilities");
const rulesTab = (page: ParentNode) => page.querySelector<HTMLButtonElement>("#settings-tab-rules");
const capabilityOption = (page: ParentNode, kind: "browserUse" | "computerUse", mode: "native" | "consensflow") =>
  page.querySelector<HTMLInputElement>(`.capability-choice[data-capability="${kind}"] input[value="${mode}"]`);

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
    const onlyRoles = rulesSetCall(saved, { chief: "", counsel: " L " });
    expect(onlyRoles).toEqual({ call: "globalRulesSet", roles: [{ role: "chief", text: "" }, { role: "counsel", text: "L" }] });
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
        { role: "counsel", text: " \n\t" },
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
// both. Worker's is empty, as the shared rules cover it.
const HEADING = "Software Engineering Best Practices";
const HELP = "Apply recommended engineering principles and role-specific guidelines as editable drafts. You can edit or remove them at any time.";
const USE = "Use recommended rules";
const APPROVED = {
  all: [
    "- Prefer the simplest solution that works. Follow the project's existing patterns.",
    "- Remove duplication and dead code in what you touch. Propose larger refactors instead of doing them.",
    "- Handle realistic failures. Skip theoretical edge cases unless the impact is serious.",
    "- Write code that reads naturally and states its intent.",
    "- Verify facts with available tools and sources. Respect explicit task restrictions.",
  ].join("\n"),
  chief: "Keep the project consistent. Report systemic problems to the user before starting work on them.",
  counsel: "Challenge unnecessary complexity, including the user's and the team's. Recommend simpler alternatives.",
  worker: "",
  frontend: "Check accessibility, responsiveness and consistency with existing screens.",
  architect: "Consider existing solutions first. Prefer clear boundaries grounded in actual requirements. Avoid premature abstractions.",
  reviewer: "Flag unnecessary complexity and duplication. Separate real problems from personal preferences.",
  tester: "Write tests that verify observable behavior and survive refactoring.",
  designer: "Keep related assets visually consistent.",
  video: "Keep video pacing, framing, and aspect ratio consistent.",
};
/** The last bullet for all roles, written out once more: it stands there alone, in no role's own text. */
const VERIFY = "- Verify facts with available tools and sources. Respect explicit task restrictions.";
/** What the host keeps of one block at most, in UTF-8 bytes (`GLOBAL_RULES_BLOCK_MAX_BYTES` in `cf-proto`). */
const HOST_BLOCK_MAX = 2500;
/** The blocks with an approved text of their own, in the order the dialog lists them. */
const RECOMMENDED_KEYS = ["all", "chief", "counsel", "worker", "frontend", "architect", "reviewer", "tester", "designer", "video"] as const;
/** Every block: the Consensus Coordinator's has no approved text, and Use recommended leaves it alone. */
const BLOCKS = ["all", "chief", "counsel", "consensusCoordinator", ...RECOMMENDED_KEYS.slice(3)] as const;
/** What the page holds once the recommended rules are saved where nothing was. */
const RECOMMENDED_HELD = { ...APPROVED, consensusCoordinator: "" };
/** The blocks with an approved text, which a press fills where they are empty. */
const FILLED = RECOMMENDED_KEYS.filter((key) => APPROVED[key] !== "");
/** Roles as a save names them, each with its approved text. */
const approvedRoles = (...roles: Array<Exclude<keyof typeof APPROVED, "all">>) => roles.map((role) => ({ role, text: APPROVED[role] }));
/** The roles that hold text once the recommended rules are saved. */
const FILLED_ROLES = approvedRoles(...FILLED.filter((key) => key !== "all"));
/** What names a field on the page or in the owner's list: read there, and never a line of a text. */
const FIELD_NAMES = [...RULE_ENTRIES.map((one) => one.label), "Image Designer", "Video Designer"];

describe("the recommended rules, as approved", () => {
  it("are the 10 approved texts, character for character, one for all and for every role, Worker's empty, and none for Lead, Advisor or the Consensus Coordinator", () => {
    expect(RECOMMENDED_RULES).toEqual(APPROVED);
    expect(Object.keys(RECOMMENDED_RULES).sort()).toEqual([...RECOMMENDED_KEYS].sort());
    expect(RULE_ENTRIES.map((one) => one.key)).toEqual([...BLOCKS]);
    expect("advisor" in RECOMMENDED_RULES).toBe(false);
    expect("lead" in RECOMMENDED_RULES).toBe(false);
    expect(FILLED).toEqual(RECOMMENDED_KEYS.filter((key) => key !== "worker"));
    // What all roles share: five bullets, the last of them the one on verifying, and in no role's own text.
    const shared = APPROVED.all.split("\n");
    expect(shared.length).toBe(5);
    expect(shared.every((line) => line.startsWith("- "))).toBe(true);
    expect(shared.at(-1)).toBe(VERIFY);
    expect(utf8Bytes(APPROVED.all)).toBe(413);
    for (const key of RECOMMENDED_KEYS) {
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
    // Nothing held, nothing typed: every block with a text is empty, none replacing. Worker already matches.
    const freshDiff = recommendedDiff(noRules(), {});
    expect(freshDiff.empty).toEqual(FILLED);
    expect(freshDiff.replacing).toEqual([]);
    expect(Object.keys(freshDiff.drafts)).toEqual(FILLED);
    expect({ ...noRules(), ...freshDiff.drafts }).toEqual(RECOMMENDED_HELD);
    expect(recommendedDrafts(noRules(), {})).toEqual(freshDiff.drafts);
    expect(rulesSetCall(noRules(), freshDiff.drafts)).toEqual({ call: "globalRulesSet", all: APPROVED.all, roles: FILLED_ROLES });
    expect(recommendedDiff(noRules(), freshDiff.drafts)).toEqual({ drafts: {}, empty: [], replacing: [] });

    const saved = rulesByKey({
      all: APPROVED.all,
      roles: [
        { role: "chief", text: "C" },
        { role: "counsel", text: APPROVED.counsel },
        { role: "worker", text: "W" },
      ],
    });
    // `all` has only trailing whitespace over its matching saved text; `worker` is cleared; `tester` is spaces only; `designer` is custom draft.
    const drafts = { all: `${APPROVED.all}  \n`, designer: "D, typed", worker: "", tester: "  \n" };
    const diff = recommendedDiff(saved, drafts);
    expect(diff.replacing).toEqual(["chief", "designer"]);
    expect(diff.empty).toEqual(["frontend", "architect", "reviewer", "tester", "video"]);
    expect(diff.drafts).toEqual({
      chief: APPROVED.chief,
      frontend: APPROVED.frontend,
      architect: APPROVED.architect,
      reviewer: APPROVED.reviewer,
      tester: APPROVED.tester,
      designer: APPROVED.designer,
      video: APPROVED.video,
    });
    // Once all differing drafts are staged, nothing differs anymore.
    expect(recommendedDiff(saved, { ...drafts, ...diff.drafts })).toEqual({ drafts: {}, empty: [], replacing: [] });

    // Text in Worker is replaced too, with nothing.
    const held = recommendedDiff(saved, {});
    expect(held.replacing).toEqual(["chief", "worker"]);
    expect(held.drafts.worker).toBe("");
  });
});

describe("AppSettingsDialog", () => {
  it("says which host it edits and warns against secrets", async () => {
    const host = rulesHost({ all: "", roles: [] });
    const page = await mount(<AppSettingsDialog key="local:1" bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(page.querySelector("dialog.app-settings")).not.toBeNull();
    expect(page.querySelector("#app-settings-title")?.textContent).toBe("App settings");
    expect(page.querySelector(".settings-host")?.textContent).toBe("Host: Local");
    expect(page.querySelector(".settings-host")?.getAttribute("data-remote")).toBeNull();
    expect(page.querySelector(".settings-head")?.textContent).toContain("Do not store secrets or tokens here");
    expect([...page.querySelectorAll('[role="tab"]')].map((tab) => tab.textContent)).toEqual([
      "Global rules",
      "Default team",
      "Default Counsel & Consensus",
      "Capabilities",
      "Quota",
    ]);
    expect(page.querySelector("#settings-tab-specs")).toBeNull();
    expect(page.querySelector("#settings-panel-specs")).toBeNull();
    expect(page.querySelector("#settings-tab-rules")?.getAttribute("aria-selected")).toBe("true");

    await show(<AppSettingsDialog key="zeewin2:2" bridge={host.bridge} hostLabel="Windows Box" isRemote host={NEW_HOST} onClose={() => undefined} />);
    expect(page.querySelector(".settings-host")?.textContent).toBe("Host: Windows Box");
    expect(page.querySelector(".settings-host")?.getAttribute("data-remote")).toBe("true");
    expect(page.querySelector(".settings-head")?.textContent).toContain("Do not store secrets or tokens here");
  });

  it("lists the eleven blocks in four groups, with filled flags and UTF-8 byte counts", async () => {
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
      ["Leadership", ["Chief", "Counsel", "Consensus Coordinator"]],
      ["Taking roles", ["Worker", "Frontend", "Architect / Advisor", "Reviewer", "Tester"]],
      ["Media", ["Image designer", "Video designer"]],
    ]);
    const keys = [...page.querySelectorAll<HTMLElement>(".rules-entry")].map((one) => one.dataset.key);
    expect(keys).toEqual(["all", "chief", "counsel", "consensusCoordinator", "worker", "frontend", "architect", "reviewer", "tester", "designer", "video"]);
    expect(entry(page, "lead")).toBeNull();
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

  it("marks the Video designer block under Media dirty and saves it independently of Image designer", async () => {
    const host = rulesHost({ all: "", roles: [{ role: "designer", text: "Keep colors consistent." }] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    const video = entry(page, "video");
    expect(video?.closest(".rules-group")?.querySelector(".rules-group-title")?.textContent).toBe("Media");
    await press(video);
    expect(editor(page)?.getAttribute("aria-label")).toBe("Rules for Video designer");
    const text = "Keep the camera steady.";
    await type(page, text);
    expect(keysWith(page, "dirty")).toEqual(["video"]);
    expect(rulesTab(page)?.textContent).toBe("Global rules1 unsaved");
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", roles: [{ role: "video", text }] }]);
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(editor(page)?.value).toBe(text);
    expect(await textIn(page, "designer")).toBe("Keep colors consistent.");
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
      { notified: ["pantry/@chief", "ledger/@counsel"] },
    );
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    const save = button(page, "Save");
    expect(save?.disabled).toBe(true);
    expect(page.querySelector(".settings-foot-status")?.textContent).toContain("No unsaved changes.");

    await press(entry(page, "counsel"));
    await type(page, "C rules  \n");
    await press(entry(page, "worker"));
    expect(editor(page)?.value).toBe("W");
    await press(button(page, "Clear block"));
    expect(editor(page)?.value).toBe("");
    expect(page.querySelector(".rules-editor-foot")?.textContent).toContain("saving clears this block");
    // Only padded: the host would keep the same text, so it is no edit.
    await press(entry(page, "chief"));
    await type(page, "C\n\n");

    // Nothing typed went with the block that was left, or with a look at the other section.
    await press(capabilitiesTab(page));
    expect(page.querySelector<HTMLElement>("#settings-panel-rules")?.hidden).toBe(true);
    expect(page.querySelector("#settings-tab-rules")?.textContent).toBe("Global rules2 unsaved");
    await press(rulesTab(page));
    await press(entry(page, "counsel"));
    expect(editor(page)?.value).toBe("C rules  \n");
    const edited = [...page.querySelectorAll<HTMLElement>('.rules-entry[data-dirty="true"]')].map((one) => one.dataset.key);
    expect(edited).toEqual(["counsel", "worker"]);
    expect(entry(page, "counsel")?.textContent).toContain("edited");
    expect(sizeOf(page, "worker")).toBe("empty");
    expect(page.querySelector(".settings-foot-status")?.textContent).toContain("2 blocks edited, not saved yet.");

    await press(save);
    const sets = host.sets();
    expect(sets).toEqual([{ call: "globalRulesSet", roles: [{ role: "counsel", text: "C rules" }, { role: "worker", text: "" }] }]);
    expect(sets[0] && "all" in sets[0]).toBe(false);

    // Saved: who was told, the host's own text in the editor, and nothing left to save.
    const said = page.querySelector(".rules-saved");
    expect(said?.getAttribute("role")).toBe("status");
    expect(said?.textContent).toContain("Saved 2 blocks.");
    expect([...page.querySelectorAll(".rules-seat")].map((seat) => seat.textContent)).toEqual(["pantry/@chief", "ledger/@counsel"]);
    expect(page.querySelectorAll('.rules-entry[data-dirty="true"]').length).toBe(0);
    expect(page.querySelector("#settings-tab-rules")?.textContent).toBe("Global rules");
    expect(editor(page)?.value).toBe("C rules");
    expect(sizeOf(page, "counsel")).toBe("7 / 2,500");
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
    expect(page.querySelector(".rules-saved")?.textContent).toBe("Saved 1 block. No running Chief or Counsel needed a note.");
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

  it("on a host too old for global rules, says so and asks it nothing, while Capabilities still opens cleanly", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let opened = 0;
    const page = await mount(
      <AppSettingsDialog
        bridge={host.bridge}
        hostLabel="Old Box"
        isRemote
        host={hostWith("fs-browse", "host-capabilities")}
        onOpenMachineSettings={() => (opened += 1)}
        onClose={() => undefined}
      />,
    );
    const rulesPanel = page.querySelector<HTMLElement>("#settings-panel-rules");
    expect(rulesPanel?.textContent).toContain("This host is too old for global rules");
    expect(rulesPanel?.textContent).toContain("The host on Old Box does not know global rules yet. Update it");
    expect(rulesPanel?.textContent).not.toContain("Specs defaults");
    expect(page.querySelector(".rules-rail")).toBeNull();
    expect(editor(page)).toBeNull();
    expect(host.reads()).toBe(0);
    await press(button(page, "Machine settings…"));
    expect(opened).toBe(1);

    // Capabilities works as on any host that supports it; no Specmint controls exist.
    await press(capabilitiesTab(page));
    await settle();
    expect(page.querySelector<HTMLElement>("#settings-panel-capabilities")?.hidden).toBe(false);
    expect(host.sent("specsGet")).toEqual([]);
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

  it("retires the Specs defaults tab and navigates cleanly between Global rules and Capabilities via keyboard", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await settle();

    const tabs = [...page.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
    expect(tabs.map((tab) => [tab.textContent, tab.getAttribute("aria-controls")])).toEqual([
      ["Global rules", "settings-panel-rules"],
      ["Default team", "settings-panel-defaultTeam"],
      ["Default Counsel & Consensus", "settings-panel-defaultCounsel"],
      ["Capabilities", "settings-panel-capabilities"],
      ["Quota", "settings-panel-quota"],
    ]);
    expect(page.querySelector("#settings-tab-specs")).toBeNull();
    expect(page.querySelector("#settings-panel-specs")).toBeNull();
    expect(page.querySelector('input[name="appSpecsFolder"]')).toBeNull();
    expect(page.querySelector('input[name="appSpecsVariant"]')).toBeNull();
    expect(page.textContent).not.toContain("Specs defaults");
    expect(page.textContent).not.toContain("Specmint");
    expect(host.sent("specsGet")).toEqual([]);

    const tablist = page.querySelector<HTMLDivElement>('[role="tablist"]')!;
    await act(async () => {
      tablist.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    await settle();
    expect(page.querySelector<HTMLButtonElement>("#settings-tab-defaultTeam")?.getAttribute("aria-selected")).toBe("true");
    expect(page.querySelector<HTMLElement>("#settings-panel-defaultTeam")?.hidden).toBe(false);

    await act(async () => {
      tablist.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    await act(async () => {
      tablist.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    await settle();
    expect(capabilitiesTab(page)?.getAttribute("aria-selected")).toBe("true");
    expect(page.querySelector<HTMLElement>("#settings-panel-capabilities")?.hidden).toBe(false);

    await act(async () => {
      tablist.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }));
    });
    await act(async () => {
      tablist.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }));
    });
    await act(async () => {
      tablist.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }));
    });
    expect(rulesTab(page)?.getAttribute("aria-selected")).toBe("true");
    expect(page.querySelector<HTMLElement>("#settings-panel-rules")?.hidden).toBe(false);

    await act(async () => {
      tablist.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true }));
    });
    expect(page.querySelector<HTMLButtonElement>("#settings-tab-quota")?.getAttribute("aria-selected")).toBe("true");

    await act(async () => {
      tablist.dispatchEvent(new KeyboardEvent("keydown", { key: "Home", bubbles: true }));
    });
    expect(rulesTab(page)?.getAttribute("aria-selected")).toBe("true");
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
    await press(capabilitiesTab(page));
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

  it("waits for a Capabilities save the same way, then asks about rules still only typed", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => (closed += 1)} />);
    await type(page, "B");
    await press(capabilitiesTab(page));
    await settle();
    const answer = host.hold("hostCapabilitiesSet");
    await press(capabilityOption(page, "browserUse", "consensflow"));
    await press(button(page, "Close"));
    expect(closed).toBe(0);
    expect(button(page, "Discard and close")).toBeUndefined();
    expect(page.querySelector(".settings-leave")?.textContent).toContain("Saving the capabilities");

    await act(async () => {
      answer();
    });
    await settle();
    expect(host.capabilities().browserUse).toBe("consensflow");
    // Saved. The rules block was never sent, so it is asked about as at any close.
    expect(closed).toBe(0);
    expect(page.querySelector(".settings-leave")?.textContent).toContain("1 global rules block is edited and not saved.");
    await press(button(page, "Discard and close"));
    expect(closed).toBe(1);
    expect(host.sets()).toEqual([]);
  });

  it("is held open only by a refusal of the save it waited for, not by an older one still shown", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let closed = 0;
    const page = await mount(
      <AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} initialSection="capabilities" onClose={() => (closed += 1)} />,
    );
    await settle();
    host.refuseNext("hostCapabilitiesSet", "the ledger is read-only");
    await press(capabilityOption(page, "browserUse", "consensflow"));
    await settle();
    expect(page.querySelector('#settings-panel-capabilities [role="alert"]')?.textContent).toContain("the ledger is read-only");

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
    for (const key of ["counsel", "reviewer"]) {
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
    expect(recommendSays(page)).toBe("Fills 9 empty fields.");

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

  it("stages the 9 texts at one press as drafts to edit, shown before Save, and asks the host nothing", async () => {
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
    expect(keysWith(page, "dirty")).toEqual(FILLED);
    expect(keysWith(page, "filled")).toEqual(FILLED);
    expect(editor(page)?.value).toBe(APPROVED.all);
    expect(sizeOf(page, "all")).toBe("413 / 2,500");
    expect(page.querySelector(".rules-meter-count")?.textContent).toBe("413 / 2,500 B");
    expect(entry(page, "chief")?.getAttribute("aria-label")).toBe("Chief: filled, 95 B of 2,500 B, edited, not saved");
    expect(entry(page, "chief")?.textContent).toContain("edited");
    expect(page.querySelector(".settings-foot-status")?.textContent).toContain("9 blocks edited, not saved yet.");
    expect(page.querySelector("#settings-tab-rules")?.textContent).toBe("Global rules9 unsaved");
    expect(button(page, "Save")?.disabled).toBe(false);
    expect(useRecommended(page)?.disabled).toBe(true);
    // Said by the offer too, to be heard, and never as a success: nothing is saved.
    const said = page.querySelector('.rules-recommend-state [role="status"]');
    expect(said?.textContent).toBe("Filled 9 empty fields as drafts, not saved yet.");
    expect(said?.getAttribute("data-tone")).toBe("pending");
    expect(recommendSays(page)).toBe("Filled 9 empty fields as drafts, not saved yet.");

    // Each block holds its own text and no more, in the one editor, to be typed over or put back.
    for (const key of FILLED) {
      expect(await textIn(page, key)).toBe(APPROVED[key]);
      expect(editor(page)?.disabled).toBe(false);
      expect(button(page, "Revert to saved")).toBeTruthy();
      expect(button(page, "Clear block")?.disabled).toBe(false);
    }
    // Worker was empty and stays so: nothing staged in it.
    expect(await textIn(page, "worker")).toBe("");
    expect(button(page, "Revert to saved")).toBeUndefined();
    await press(entry(page, "chief"));
    await type(page, `${APPROVED.chief}\nAnd keep the board short.`);
    expect(editor(page)?.value).toBe(`${APPROVED.chief}\nAnd keep the board short.`);
    expect(sizeOf(page, "chief")).toBe("121 / 2,500");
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

    expect(host.sets()).toEqual([{ call: "globalRulesSet", all: APPROVED.all, roles: FILLED_ROLES }]);
    expect(rulesByKey(host.rules())).toEqual(RECOMMENDED_HELD);
    const sent = JSON.stringify(host.sets());
    for (const words of [HEADING, HELP, USE, "Apply recommended"]) {
      expect(sent).not.toContain(words);
    }
    const texts = host.sets().flatMap((call) => (call.call === "globalRulesSet" ? [call.all ?? "", ...(call.roles ?? []).map((one) => one.text)] : []));
    expect(texts.length).toBe(9);
    for (const line of texts.flatMap((text) => text.split("\n"))) {
      expect(FIELD_NAMES).not.toContain(line.trim());
    }

    // Saved as any edit is: who was told, the host's text in the editor, nothing left to save or apply.
    expect(page.querySelector(".rules-saved")?.textContent).toContain("Saved 9 blocks.");
    expect([...page.querySelectorAll(".rules-seat")].map((seat) => seat.textContent)).toEqual(["pantry/@chief"]);
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(keysWith(page, "filled")).toEqual(FILLED);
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
    await press(entry(page, "designer"));
    await type(page, "D, typed and not saved");
    // Saved text cleared, the clear not saved yet (now empty).
    await press(entry(page, "worker"));
    await press(button(page, "Clear block"));
    expect(recommendSays(page)).toBe("Fills 6 empty fields and replaces 2 fields with different text.");

    const asked = host.calls.length;
    await press(useRecommended(page));
    expect(host.calls.length).toBe(asked);
    // Nothing overwritten before confirmation.
    expect(recommendConfirm(page)?.getAttribute("role")).toBe("alert");
    expect(recommendConfirm(page)?.textContent).toContain(
      "Replace existing text in 2 fields and fill 6 empty fields with recommended rules? Changes stay as drafts until you Save.",
    );
    expect(await textIn(page, "chief")).toBe("C, saved");
    expect(await textIn(page, "designer")).toBe("D, typed and not saved");
    expect(await textIn(page, "worker")).toBe("");
    expect(await textIn(page, "all")).toBe("");

    // Cancelling leaves everything untouched and returns focus to the button.
    await press(button(page, "Cancel"));
    expect(recommendConfirm(page)).toBeNull();
    expect(document.activeElement).toBe(useRecommended(page));
    expect(await textIn(page, "chief")).toBe("C, saved");
    expect(await textIn(page, "designer")).toBe("D, typed and not saved");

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
    await press(entry(page, "designer"));
    await type(page, "D, edited again");
    expect(recommendConfirm(page)).toBeNull();

    // Confirming Replace stages all differing blocks as drafts, leaving the host untouched until Save.
    await press(useRecommended(page));
    expect(recommendConfirm(page)).not.toBeNull();
    await press(button(page, "Replace"));
    expect(recommendConfirm(page)).toBeNull();
    expect(host.calls.length).toBe(asked);
    expect(host.sets()).toEqual([]);
    expect(recommendSays(page)).toBe("Filled 6 empty fields and replaced 2 fields as drafts, not saved yet.");
    expect(useRecommended(page)?.disabled).toBe(true);
    // Counsel already matched saved on the host, so the other 9 are dirty drafts.
    expect(keysWith(page, "dirty")).toEqual(["all", "chief", "worker", "frontend", "architect", "reviewer", "tester", "designer", "video"]);
    for (const key of RECOMMENDED_KEYS) {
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
        roles: approvedRoles("chief", "worker", "frontend", "architect", "reviewer", "tester", "designer", "video"),
      },
    ]);
    expect(rulesByKey(host.rules())).toEqual(RECOMMENDED_HELD);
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
        roles: [{ role: "chief", text: "Chief, as I want it." }, ...approvedRoles("counsel", "frontend", "architect", "reviewer", "designer", "video")],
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
    expect(keysWith(page, "dirty").length).toBe(9);

    // Closing asks, as for anything typed and not saved.
    await press(button(page, "Close"));
    expect(closed).toBe(0);
    expect(page.querySelector(".settings-leave")?.textContent).toContain("9 global rules blocks are edited and not saved.");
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
    expect(recommendSays(page)).toBe("Fills 8 empty fields and replaces 1 field with different text.");

    // Every block holds text, but one differs from recommended: button stays enabled!
    const custom = rulesHost({ all: "Mine.", roles: FILLED_ROLES });
    await show(<AppSettingsDialog key="custom" bridge={custom.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(useRecommended(page)?.disabled).toBe(false);
    expect(recommendSays(page)).toBe("Replaces 1 field with different text.");
    expect(keysWith(page, "dirty")).toEqual([]);

    // Every block already matches recommended: button is disabled, and it says so.
    const matching = rulesHost({ all: APPROVED.all, roles: FILLED_ROLES });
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

  it("clears a Worker block that holds text, and says so before it does", async () => {
    const host = rulesHost({ all: APPROVED.all, roles: [...FILLED_ROLES, { role: "worker", text: "Old worker rules." }] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(recommendSays(page)).toBe("Replaces 1 field with different text.");

    await press(useRecommended(page));
    expect(recommendConfirm(page)?.textContent).toContain(
      "Replace existing text in Worker with recommended rules? Worker will be cleared: the shared rules cover it. Changes stay as drafts until you Save.",
    );
    await press(button(page, "Replace"));
    expect(keysWith(page, "dirty")).toEqual(["worker"]);
    expect(await textIn(page, "worker")).toBe("");
    expect(page.querySelector(".rules-editor-foot .dialog-note")?.textContent).toBe("Empty: saving clears this block on the host.");

    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", roles: [{ role: "worker", text: "" }] }]);
    expect(host.rules().roles).toEqual(FILLED_ROLES);
    expect(recommendSays(page)).toBe(ALREADY_RECOMMENDED);
    expect(useRecommended(page)?.disabled).toBe(true);
  });

  it("names Worker as cleared when every block holds other text, as after the recommended wording changes", async () => {
    const host = rulesHost({ all: "Earlier rules.", roles: RECOMMENDED_KEYS.filter((key) => key !== "all").map((role) => ({ role, text: `Earlier ${role} rules.` })) });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(recommendSays(page)).toBe("Replaces 10 fields with different text.");

    await press(useRecommended(page));
    expect(recommendConfirm(page)?.textContent).toContain(
      "Replace existing text in 10 fields with recommended rules? Worker will be cleared: the shared rules cover it. Changes stay as drafts until you Save.",
    );
    await press(button(page, "Replace"));
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([
      { call: "globalRulesSet", all: APPROVED.all, roles: approvedRoles("chief", "counsel", "worker", "frontend", "architect", "reviewer", "tester", "designer", "video") },
    ]);
    expect(rulesByKey(host.rules())).toEqual(RECOMMENDED_HELD);
    expect(recommendSays(page)).toBe(ALREADY_RECOMMENDED);
  });

  it("holds a staged text to the host's limit as it holds a typed one", async () => {
    const host = rulesHost({ all: "", roles: [] }, { blockMaxBytes: 300 });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    await press(useRecommended(page));
    // Only the block for all roles is larger than this host's 300 B: named, and nothing is saved until it fits.
    expect(keysWith(page, "dirty")).toEqual(FILLED);
    expect(entry(page, "all")?.dataset.over).toBe("true");
    expect(page.querySelector(".rules-over-list")?.textContent).toContain("Over the limit: All roles");
    expect(button(page, "Save")?.disabled).toBe(true);
    await type(page, "- Keep it simple.");
    expect(button(page, "Save")?.disabled).toBe(false);
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", all: "- Keep it simple.", roles: FILLED_ROLES }]);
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
    expect(page.querySelector(".rules-meter-count")?.textContent).toBe("95 / 2,500 B");
    await press(entry(page, "worker"));
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.roles[1]?.text);
    expect(editor(page)?.value).toBe(APPROVED.worker);
    await press(entry(page, "all"));
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.all);
    expect(editor(page)?.value).toBe(APPROVED.all);

    // Saved, the built-in text stays intact and the saved block is the person's text alone.
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", all: APPROVED.all, roles: FILLED_ROLES }]);
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.all);
    await press(entry(page, "chief"));
    expect(builtInToggle(page)?.getAttribute("aria-expanded")).toBe("true");
    expect(builtInText(page)?.textContent).toBe(BUILT_IN.roles[0]?.text);
  });
});

// [OE-09] Architect and Advisor are one role with one ordinary block: typed in, staged, put back,
// cleared and saved as every other is, with nothing said of how its rules were kept before.
const ROLE = "Architect / Advisor";
const ARCH = "Design for the long run.\nWeigh three options first — 比較する.";
/** Earlier rules a one-time legacy transition left on the host: sent with the rules, and never shown. */
const EARLIER: RoleRulesArchive = { resolvedAtMs: Date.UTC(2026, 11, 17, 9, 30), architect: "Earlier Architect text, kept apart.", advisor: "Earlier Advisor text, kept apart." };
/** Built-in instructions for the role and for one beside it, to see both blocks drawn the same. */
const ROLE_BUILT_IN: GlobalRules = {
  all: "",
  roles: [
    { role: "architect", text: "You are an architect / advisor (**@<name>**).\n\n## Your role\n- Weigh the options, then design." },
    { role: "reviewer", text: "You are a reviewer (**@<name>**)." },
  ],
};
const rulesPanel = (page: ParentNode) => page.querySelector<HTMLElement>("#settings-panel-rules");
/** What a block's editor pane is made of, in order: every part by tag, class and role, and no word of its text. */
const paneShape = (page: ParentNode) =>
  [...(page.querySelector(".rules-editor")?.querySelectorAll("*") ?? [])].map(
    (one) => `${one.tagName.toLowerCase()}.${one.getAttribute("class") ?? ""}${one.hasAttribute("role") ? `[${one.getAttribute("role")}]` : ""}`,
  );
/** What a block's line in the list is made of. */
const entryShape = (page: ParentNode, key: string) => [...(entry(page, key)?.children ?? [])].map((one) => one.className);
/** The presses in a part of the page, by their words. */
const buttonsIn = (part: ParentNode | null) => [...(part?.querySelectorAll("button") ?? [])].map((one) => one.textContent?.trim());
/** The kinds of call the host was sent, each once. */
const kindsSent = (host: ReturnType<typeof rulesHost>) => [...new Set(host.calls.map((call) => call.call))];

describe("[OE-09] Architect / Advisor rules: one ordinary block", () => {
  it("is typed in, put back, cleared and saved as every other role's block is", async () => {
    const host = rulesHost({ all: "", roles: [{ role: "architect", text: ARCH }, { role: "reviewer", text: "R" }] }, { notified: ["pantry/@chief"] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    // One block for the role, said in the list as any filled block is; none of an Advisor's own.
    expect(entry(page, "advisor")).toBeNull();
    expect(utf8Bytes(ARCH)).toBeGreaterThan(ARCH.length);
    expect(entry(page, "architect")?.getAttribute("aria-label")).toBe(`${ROLE}: filled, ${utf8Bytes(ARCH)} B of 2,500 B`);
    expect(entryShape(page, "architect")).toEqual(entryShape(page, "reviewer"));

    await press(entry(page, "architect"));
    expect(page.querySelector("#rules-editor-title")?.textContent).toBe(ROLE);
    expect(editor(page)?.getAttribute("aria-label")).toBe(`Rules for ${ROLE}`);
    expect(editor(page)?.value).toBe(ARCH);
    expect(editor(page)?.disabled).toBe(false);
    // Read, and not an edit.
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(button(page, "Save")?.disabled).toBe(true);

    // Typed in, then put back as saved.
    await type(page, `${ARCH}\nAnd say which you would pick.`);
    expect(keysWith(page, "dirty")).toEqual(["architect"]);
    expect(rulesTab(page)?.textContent).toBe("Global rules1 unsaved");
    await press(button(page, "Revert to saved"));
    expect(editor(page)?.value).toBe(ARCH);
    expect(keysWith(page, "dirty")).toEqual([]);

    // Cleared and saved: an empty text under the role's own name, and no other block named.
    await press(button(page, "Clear block"));
    expect(editor(page)?.value).toBe("");
    expect(page.querySelector(".rules-editor-foot .dialog-note")?.textContent).toBe("Empty: saving clears this block on the host.");
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", roles: [{ role: "architect", text: "" }] }]);
    expect(page.querySelector(".rules-saved")?.textContent).toBe("Saved 1 block. Told to re-read their role brief: pantry/@chief");
    expect(entry(page, "architect")?.getAttribute("aria-label")).toBe(`${ROLE}: empty`);
    expect(host.rules().roles).toEqual([{ role: "reviewer", text: "R" }]);

    // Written anew and saved, as the host will keep it.
    await type(page, "  Weigh, then design.\r\n");
    await press(button(page, "Save"));
    expect(host.sets().at(-1)).toEqual({ call: "globalRulesSet", roles: [{ role: "architect", text: "Weigh, then design." }] });
    expect(editor(page)?.value).toBe("Weigh, then design.");
    expect(sizeOf(page, "architect")).toBe("19 / 2,500");
    expect(kindsSent(host)).toEqual(["globalRulesGet", "globalRulesSet"]);
  });

  it("is filled and replaced by Use recommended rules as every other block is, and saved by the one Save", async () => {
    // Nothing held: it is one of the nine filled at a press.
    const empty = rulesHost({ all: "", roles: [] });
    let page = await mount(<AppSettingsDialog key="empty" bridge={empty.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(recommendSays(page)).toBe("Fills 9 empty fields.");
    await press(useRecommended(page));
    expect(keysWith(page, "dirty")).toEqual(FILLED);
    expect(await textIn(page, "architect")).toBe(APPROVED.architect);
    await press(button(page, "Save"));
    expect(empty.sets()).toEqual([{ call: "globalRulesSet", all: APPROVED.all, roles: FILLED_ROLES }]);
    expect(empty.rules().roles).toContainEqual({ role: "architect", text: APPROVED.architect });
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();

    // A text of the person's own in it, with every other block as recommended: asked about by its name, then replaced.
    const others = FILLED_ROLES.filter((one) => one.role !== "architect");
    const own = rulesHost({ all: APPROVED.all, roles: [...others, { role: "architect", text: "Mine." }] });
    page = await mount(<AppSettingsDialog key="own" bridge={own.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(recommendSays(page)).toBe("Replaces 1 field with different text.");
    await press(useRecommended(page));
    expect(recommendConfirm(page)?.textContent).toBe(
      `Replace existing text in ${ROLE} with recommended rules? Changes stay as drafts until you Save.CancelReplace`,
    );
    expect(own.sets()).toEqual([]);
    await press(button(page, "Replace"));
    expect(keysWith(page, "dirty")).toEqual(["architect"]);
    expect(await textIn(page, "architect")).toBe(APPROVED.architect);
    // A draft like any typed: put back as saved, staged again, and saved.
    await press(button(page, "Revert to saved"));
    expect(editor(page)?.value).toBe("Mine.");
    await press(useRecommended(page));
    await press(button(page, "Replace"));
    await press(button(page, "Save"));
    expect(own.sets()).toEqual([{ call: "globalRulesSet", roles: [{ role: "architect", text: APPROVED.architect }] }]);
    expect(recommendSays(page)).toBe(ALREADY_RECOMMENDED);
    expect(useRecommended(page)?.disabled).toBe(true);
  });

  it("is drawn as any other block, with no chooser, origin or earlier text, also where the host sends a backup of earlier rules", async () => {
    const rules: GlobalRules = { all: "", roles: [{ role: "architect", text: ARCH }, { role: "reviewer", text: "R" }] };
    const shapes: Record<string, { architect: string[]; reviewer: string[] }> = {};
    for (const [name, archive] of [["plain", undefined], ["backup", EARLIER]] as const) {
      const host = rulesHost(rules, { builtIn: ROLE_BUILT_IN, ...(archive ? { archive } : {}) });
      const page = await mount(<AppSettingsDialog key={name} bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
      // The list: eleven blocks, each line made of the same parts, and nothing on the page above them but the offer.
      expect([...page.querySelectorAll<HTMLElement>(".rules-entry")].map((one) => one.dataset.key)).toEqual([...BLOCKS]);
      expect(entryShape(page, "architect")).toEqual(entryShape(page, "reviewer"));
      expect(rulesPanel(page)?.querySelector(".settings-panel")?.firstElementChild).toBe(recommend(page));

      // Whichever block is shown: nothing to choose between, nothing dated, nothing said aloud, and no word of the earlier texts.
      for (const key of BLOCKS) {
        await press(entry(page, key));
        expect(rulesPanel(page)?.querySelector('input, fieldset, time, [role="alert"], [role="note"]'), key).toBeNull();
        expect(page.textContent, key).not.toContain(EARLIER.architect);
        expect(page.textContent, key).not.toContain(EARLIER.advisor);
      }

      // Its pane: the one editor, and above it one disclosure alone, the built-in instructions.
      await press(entry(page, "reviewer"));
      const reviewer = paneShape(page);
      await press(entry(page, "architect"));
      const architect = paneShape(page);
      shapes[name] = { architect, reviewer };
      expect(architect).toEqual(reviewer);
      expect(page.querySelectorAll(".rules-editor textarea").length).toBe(1);
      const folds = [...page.querySelectorAll<HTMLButtonElement>(".rules-editor button[aria-expanded]")];
      expect(folds.map((one) => one.getAttribute("aria-label"))).toEqual([`Built-in instructions for ${ROLE}`]);
      expect(buttonsIn(page.querySelector(".rules-editor"))).toEqual(["Built-in instructions", "Clear block"]);
      await press(folds[0]);
      expect(builtInText(page)?.textContent).toBe(ROLE_BUILT_IN.roles[0]?.text);
      expect(builtInText(page)?.getAttribute("aria-label")).toBe(`Built-in instructions for ${ROLE}, read-only`);
      expect(page.textContent).not.toContain(EARLIER.architect);
      await press(folds[0]);

      // Edited and saved with the backup on the wire: the block's own text, under its own name.
      await type(page, "Weigh, then design.");
      await press(button(page, "Save"));
      expect(host.sets()).toEqual([{ call: "globalRulesSet", roles: [{ role: "architect", text: "Weigh, then design." }] }]);
      expect(page.querySelector(".rules-saved")?.textContent).toBe("Saved 1 block. No running Chief or Counsel needed a note.");
      expect(paneShape(page)).toEqual(architect);
      expect(page.textContent).not.toContain(EARLIER.advisor);
      expect(kindsSent(host)).toEqual(["globalRulesGet", "globalRulesSet"]);
      act(() => root?.unmount());
      root = null;
      document.body.replaceChildren();
    }
    // The backup changes nothing drawn.
    expect(shapes.backup).toEqual(shapes.plain);
  });

  it("leaves every other block as it was: each is saved alone, and none moves with it", async () => {
    const start: GlobalRules = { all: "For all.", roles: RECOMMENDED_KEYS.filter((key) => key !== "all").map((role) => ({ role, text: `For ${role}.` })) };
    const host = rulesHost(start, { archive: EARLIER });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect(keysWith(page, "filled")).toEqual([...RECOMMENDED_KEYS]);
    const rest = RECOMMENDED_KEYS.filter((key) => key !== "architect");

    // The role's block saved: no other is sent, and each reads as before.
    await press(entry(page, "architect"));
    await type(page, "Weigh, then design.");
    expect(keysWith(page, "dirty")).toEqual(["architect"]);
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", roles: [{ role: "architect", text: "Weigh, then design." }] }]);
    for (const key of rest) {
      expect(await textIn(page, key), key).toBe(`For ${key}.`);
    }
    expect(host.rules().all).toBe("For all.");
    expect(host.rules().roles.filter((one) => one.role !== "architect")).toEqual(start.roles.filter((one) => one.role !== "architect"));

    // Another block saved: the role's is not sent with it, and stays as saved.
    await press(entry(page, "reviewer"));
    await type(page, "Review it twice.");
    await press(button(page, "Save"));
    expect(host.sets().at(-1)).toEqual({ call: "globalRulesSet", roles: [{ role: "reviewer", text: "Review it twice." }] });
    expect(await textIn(page, "architect")).toBe("Weigh, then design.");
    expect(keysWith(page, "dirty")).toEqual([]);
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
const gear = (page: ParentNode) => page.querySelector<HTMLButtonElement>('button[aria-label="App settings"]');

describe("the App settings gear in the top bar", () => {
  it("is enabled with no project open while a host is connected, and opens App settings on that host", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<App link={linkIn(connected(), host.request)} />);
    expect(page.textContent).toContain("None yet. Start one with New project.");
    expect(gear(page)?.getAttribute("title")).toBe("App settings");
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

  it("closes App settings on a new connection and reads the host afresh without the previous draft", async () => {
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
    expect(page.querySelector("dialog.app-settings")).toBeNull();
    expect(host.reads()).toBe(reads);
    await press(gear(page));
    expect(page.querySelector("dialog.app-settings")).not.toBeNull();
    expect(host.reads()).toBe(reads + 1);
    expect(editor(page)?.value).toBe("A");
    expect(page.querySelectorAll('.rules-entry[data-dirty="true"]').length).toBe(0);
  });

  it("shows no Specs defaults link or Specmint controls in Project settings", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const project = { slug: "pantry", name: "Pantry", dir: "/Users/demo/pantry", description: "", paused: false };
    const link = linkIn(connected(), async (req) => {
      if (req.op === "board" && req.call.call === "projectList") {
        return { kind: "board", reply: { reply: "projects", projects: [project] } };
      }
      if (req.op === "board" && req.call.call === "show") {
        return { kind: "board", reply: { reply: "board", board: { project, change: 1, members: [], tasks: [], unreadForYou: 0, defaultTeamDiffering: [] } } };
      }
      return host.request(req);
    });
    const page = await mount(<App link={link} />);
    await act(async () => {
      await Promise.resolve();
    });
    await press(button(page, "Settings"));
    await act(async () => {
      await Promise.resolve();
    });
    expect(button(page, "Edit specs defaults in Settings…")).toBeUndefined();
    expect(page.querySelector('select[name="specsMode"]')).toBeNull();
    expect(page.querySelector('input[name="specsFolder"]')).toBeNull();
    expect(page.querySelector('select[name="specsVariant"]')).toBeNull();
    expect(page.textContent).not.toContain("Specmint");
    expect(host.sent("specsGet")).toEqual([]);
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
