// @vitest-environment jsdom
// Settings (the gear, GR-08/GR-09): reachable with no project open, keyed by machine and
// connection, says which host it edits, and holds the Default rules (eleven blocks, one editor,
// one Save of what changed) beside Capabilities. The presets above the blocks: `rules.test.tsx`.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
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
import { RULE_ENTRIES, utf8Bytes } from "./globalRules";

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

/**
 * A host that keeps Default rules as the real one does (a patch on what it holds, empty blocks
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
  opts: { blockMaxBytes?: number; refuseReads?: number; builtIn?: GlobalRules; archive?: RoleRulesArchive } = {},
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
  const told = (): HostResponse => ({ kind: "board", reply: { reply: "globalRules", settings: view(), notified: [] } });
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
        return { kind: "error", code: "refused", message: "rules are not wired on this host yet" };
      }
      return told();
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

const keysWith = (page: ParentNode, flag: "dirty" | "filled") => [...page.querySelectorAll<HTMLElement>(`.rules-entry[data-${flag}="true"]`)].map((one) => one.dataset.key);

/** The text in a block's editor, by picking the block. */
async function textIn(page: ParentNode, key: string): Promise<string | undefined> {
  await press(entry(page, key));
  return editor(page)?.value;
}

describe("AppSettingsDialog", () => {
  it("says which host it edits and warns against secrets", async () => {
    const host = rulesHost({ all: "", roles: [] });
    const page = await mount(<AppSettingsDialog key="local:1" bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
    expect(page.querySelector("dialog.app-settings")).not.toBeNull();
    expect(page.querySelector("#app-settings-title")?.textContent).toBe("App settings");
    expect(page.querySelector(".settings-host")?.textContent).toBe("Host: Local");
    expect(page.querySelector(".settings-host")?.getAttribute("data-remote")).toBeNull();
    expect(page.querySelector(".settings-head")?.textContent).toContain("Do not store secrets or tokens here");
    expect([...page.querySelectorAll('[role="tab"]')].map((tab) => tab.textContent)).toEqual([
      "Default rules",
      "Default team",
      "Default Counsel & Consensus",
      "Capabilities",
      "Quota",
    ]);
    expect(page.querySelector("#settings-tab-specs")).toBeNull();
    expect(page.querySelector("#settings-panel-specs")).toBeNull();
    expect(page.querySelector("#settings-tab-rules")?.getAttribute("aria-selected")).toBe("true");

    await show(<AppSettingsDialog key="zeewin2:2" bridge={host.bridge} hostLabel="Windows Box" isRemote onClose={() => undefined} />);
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
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);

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
    expect(entry(page, "chief")?.getAttribute("aria-label")).toBe("Chief: filled, 13 B of 2,500 B, edited");
  });

  it("marks the Video designer block under Media dirty and saves it independently of Image designer", async () => {
    const host = rulesHost({ all: "", roles: [{ role: "designer", text: "Keep colors consistent." }] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
    const video = entry(page, "video");
    expect(video?.closest(".rules-group")?.querySelector(".rules-group-title")?.textContent).toBe("Media");
    await press(video);
    expect(editor(page)?.getAttribute("aria-label")).toBe("Rules for Video designer");
    const text = "Keep the camera steady.";
    await type(page, text);
    expect(keysWith(page, "dirty")).toEqual(["video"]);
    expect(rulesTab(page)?.textContent).toBe("Default rules1 unsaved");
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", roles: [{ role: "video", text }] }]);
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(editor(page)?.value).toBe(text);
    expect(await textIn(page, "designer")).toBe("Keep colors consistent.");
  });

  it("blocks a block over the host's limit, in the editor, in the list and at Save", async () => {
    const host = rulesHost({ all: "", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
    const save = button(page, "Save");
    expect(save?.disabled).toBe(true);

    // 1,250 two-byte characters are exactly 2,500 bytes: allowed, and a new line after them is not counted.
    await press(entry(page, "frontend"));
    await type(page, `${"é".repeat(1250)}\n`);
    expect(sizeOf(page, "frontend")).toBe("2,500 / 2,500");
    expect(entry(page, "frontend")?.dataset.over).toBeUndefined();
    expect(page.querySelector(".rules-editor-foot .dialog-refusal")).toBeNull();
    expect(save?.disabled).toBe(false);

    // One byte more is too many, though it is far under 2,500 characters.
    await type(page, `${"é".repeat(1250)}a`);
    expect(sizeOf(page, "frontend")).toBe("2,501 / 2,500");
    expect(entry(page, "frontend")?.dataset.over).toBe("true");
    expect(editor(page)?.getAttribute("aria-invalid")).toBe("true");
    const alert = page.querySelector(".rules-editor-foot .dialog-refusal");
    expect(alert?.getAttribute("role")).toBe("alert");
    expect(alert?.textContent).toContain("2,501 B is 1 B over the limit of 2,500 B");
    expect(page.querySelector(".rules-meter")?.getAttribute("data-tone")).toBe("over");
    expect(save?.disabled).toBe(true);

    // Another block edited and fine: Save stays blocked, and says by which block.
    await press(entry(page, "chief"));
    await type(page, "Short and fine.");
    expect(page.querySelector(".rules-editor-foot .dialog-refusal")).toBeNull();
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
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
    await type(page, "twelve bytes");
    expect(page.querySelector(".rules-meter-count")?.textContent).toBe("12 / 12 B");
    expect(button(page, "Save")?.disabled).toBe(false);
    await type(page, "thirteen byte");
    expect(page.querySelector(".rules-editor-foot .dialog-refusal")?.textContent).toContain("13 B is 1 B over the limit of 12 B");
    expect(button(page, "Save")?.disabled).toBe(true);
  });

  it("keeps every draft across blocks and sections, and saves only what changed", async () => {
    const host = rulesHost({ all: "A", roles: [{ role: "chief", text: "C" }, { role: "worker", text: "W" }] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
    const save = button(page, "Save");
    expect(save?.disabled).toBe(true);
    expect(page.querySelector(".settings-foot-status")?.textContent).toContain("No unsaved changes.");

    await press(entry(page, "counsel"));
    await type(page, "C rules  \n");
    await press(entry(page, "worker"));
    expect(editor(page)?.value).toBe("W");
    await press(button(page, "Clear block"));
    expect(editor(page)?.value).toBe("");
    expect(page.querySelector(".rules-editor-foot")?.textContent).toContain("Empty: this block is cleared.");
    // Only padded: the host would keep the same text, so it is no edit.
    await press(entry(page, "chief"));
    await type(page, "C\n\n");

    // Nothing typed went with the block that was left, or with a look at the other section.
    await press(capabilitiesTab(page));
    expect(page.querySelector<HTMLElement>("#settings-panel-rules")?.hidden).toBe(true);
    expect(page.querySelector("#settings-tab-rules")?.textContent).toBe("Default rules2 unsaved");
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

    // Saved: who gets them and who does not, the host's own text in the editor, and nothing left to save.
    const said = page.querySelector(".rules-saved");
    expect(said?.getAttribute("role")).toBe("status");
    expect(said?.textContent).toBe("Saved 2 blocks. New threads begin with these rules. Existing threads keep theirs.");
    expect(page.querySelectorAll('.rules-entry[data-dirty="true"]').length).toBe(0);
    expect(page.querySelector("#settings-tab-rules")?.textContent).toBe("Default rules");
    expect(editor(page)?.value).toBe("C rules");
    expect(sizeOf(page, "counsel")).toBe("7 / 2,500");
    expect(entry(page, "worker")?.dataset.filled).toBeUndefined();
    expect(save?.disabled).toBe(true);

    // The block for all roles alone: cleared with an empty text, and no role is named.
    await press(entry(page, "all"));
    await press(button(page, "Clear block"));
    expect(button(page, "Revert")).toBeTruthy();
    await press(save);
    const second = host.sets()[1];
    expect(second).toEqual({ call: "globalRulesSet", all: "" });
    expect(second && "roles" in second).toBe(false);
    expect(entry(page, "all")?.dataset.filled).toBeUndefined();
  });

  it("puts a block back as saved", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
    await type(page, "A, edited");
    expect(button(page, "Save")?.disabled).toBe(false);
    await press(button(page, "Revert"));
    expect(editor(page)?.value).toBe("A");
    expect(button(page, "Revert")).toBeUndefined();
    expect(button(page, "Save")?.disabled).toBe(true);

    await type(page, "B");
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", all: "B" }]);
    expect(page.querySelector(".rules-saved")?.textContent).toBe("Saved 1 block. New threads begin with these rules. Existing threads keep theirs.");
  });

  it("keeps what was typed when the host refuses a save", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req) =>
        req.op === "board" && req.call.call === "globalRulesSet" ? { kind: "error", code: "refused", message: "only you may change the Default rules" } : host.request(req),
    };
    const page = await mount(<AppSettingsDialog bridge={bridge} hostLabel="Local" onClose={() => undefined} />);
    await type(page, "B");
    await press(button(page, "Save"));
    expect(page.querySelector('.settings-foot-status [role="alert"]')?.textContent).toBe("Not saved: only you may change the Default rules");
    expect(editor(page)?.value).toBe("B");
    expect(entry(page, "all")?.dataset.dirty).toBe("true");
    expect(button(page, "Save")?.disabled).toBe(false);
  });

  it("keeps the draft when the connection drops for a moment, and cannot save it meanwhile", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" connected onClose={() => undefined} />);
    await type(page, "A, edited");
    await show(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" connected={false} onClose={() => undefined} />);
    expect(editor(page)?.value).toBe("A, edited");
    expect(page.querySelector(".settings-foot-status")?.textContent).toContain("Not connected to the host");
    expect(button(page, "Save")?.disabled).toBe(true);
    await show(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" connected onClose={() => undefined} />);
    expect(editor(page)?.value).toBe("A, edited");
    expect(button(page, "Save")?.disabled).toBe(false);
    expect(host.reads()).toBe(1);
  });

  it("shows why the rules could not be read, and reads them again when asked", async () => {
    const host = rulesHost({ all: "A", roles: [] }, { refuseReads: 1 });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
    expect(page.textContent).toContain("The Default rules could not be read");
    expect(page.querySelector('#settings-panel-rules [role="alert"]')?.textContent).toBe("rules are not wired on this host yet");
    expect(editor(page)).toBeNull();
    expect(entry(page, "all")?.disabled).toBe(true);
    expect(button(page, "Save")?.disabled).toBe(true);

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
    const page = await mount(<AppSettingsDialog key="local:1" bridge={local.bridge} hostLabel="Local" onClose={() => undefined} />);
    await press(entry(page, "chief"));
    await type(page, "A draft for the local host");
    expect(entry(page, "chief")?.dataset.dirty).toBe("true");

    // The same key: the same dialog, and the draft with it.
    await show(<AppSettingsDialog key="local:1" bridge={local.bridge} hostLabel="Local" onClose={() => undefined} />);
    expect(editor(page)?.value).toBe("A draft for the local host");
    expect(local.reads()).toBe(1);

    // The same machine connected to anew: read again, the draft gone.
    await show(<AppSettingsDialog key="local:2" bridge={local.bridge} hostLabel="Local" onClose={() => undefined} />);
    expect(local.reads()).toBe(2);
    expect(entry(page, "all")?.getAttribute("aria-current")).toBe("true");
    expect(editor(page)?.value).toBe("Local rules");
    expect(page.querySelectorAll('.rules-entry[data-dirty="true"]').length).toBe(0);

    // Another machine: its own rules, under its own name.
    await show(<AppSettingsDialog key="zeewin2:3" bridge={remote.bridge} hostLabel="Windows Box" isRemote onClose={() => undefined} />);
    expect(remote.reads()).toBe(1);
    expect(page.querySelector(".settings-host")?.textContent).toBe("Host: Windows Box");
    expect(editor(page)?.value).toBe("");
    expect([...page.querySelectorAll<HTMLElement>('.rules-entry[data-filled="true"]')].map((one) => one.dataset.key)).toEqual(["tester"]);
  });

  it("asks before closing with rules edited and not saved, and never by a browser dialog", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => (closed += 1)} />);
    const dialog = page.querySelector<HTMLDialogElement>("dialog");
    await type(page, "A, edited");

    await press(button(page, "Close"));
    expect(closed).toBe(0);
    expect(page.querySelector(".settings-leave")?.textContent).toContain("1 Default rules block is edited and not saved.");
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

  it("opens with the focus on its section's tab, though the dialog gives it to its first button as it is shown", async () => {
    const shown = vi.spyOn(HTMLDialogElement.prototype, "showModal").mockImplementation(function (this: HTMLDialogElement) {
      this.open = true;
      this.querySelector("button")?.focus();
    });
    const host = rulesHost({ all: "", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" initialSection="capabilities" onClose={() => undefined} />);
    expect(shown).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(capabilitiesTab(page));
    shown.mockRestore();
  });

  it("closes at once with nothing unsaved", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => (closed += 1)} />);
    const esc = new Event("cancel", { cancelable: true });
    await act(async () => {
      page.querySelector("dialog")?.dispatchEvent(esc);
    });
    expect(esc.defaultPrevented).toBe(false);
    await press(button(page, "Close"));
    expect(closed).toBe(1);
    expect(page.querySelector(".settings-leave")).toBeNull();
  });

  it("retires the Specs defaults tab and navigates cleanly between Default rules and Capabilities via keyboard", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
    await settle();

    const tabs = [...page.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
    expect(tabs.map((tab) => [tab.textContent, tab.getAttribute("aria-controls")])).toEqual([
      ["Default rules", "settings-panel-rules"],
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
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => (closed += 1)} />);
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
    expect(strip?.textContent).toContain("Saving the default rules");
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
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => (closed += 1)} />);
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
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => (closed += 1)} />);
    await type(page, "B");
    const answer = host.hold("globalRulesSet");
    host.refuseNext("globalRulesSet", "only you may change the Default rules");
    await press(button(page, "Save"));
    await press(capabilitiesTab(page));
    await press(button(page, "Close"));
    expect(page.querySelector(".settings-leave")?.textContent).toContain("Saving the default rules");

    await act(async () => {
      answer();
    });
    await settle();
    expect(closed).toBe(0);
    expect(host.rules().all).toBe("A");
    expect(page.querySelector(".settings-leave")).toBeNull();
    expect(rulesTab(page)?.getAttribute("aria-selected")).toBe("true");
    expect(editor(page)?.value).toBe("B");
    expect(page.querySelector('#settings-panel-rules .settings-foot-status [role="alert"]')?.textContent).toBe("Not saved: only you may change the Default rules");

    // Nothing is on its way now, so what was not saved may be discarded.
    await press(button(page, "Close"));
    await press(button(page, "Discard and close"));
    expect(closed).toBe(1);
  });

  it("waits for a Capabilities save the same way, then asks about rules still only typed", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let closed = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => (closed += 1)} />);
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
    expect(page.querySelector(".settings-leave")?.textContent).toContain("1 Default rules block is edited and not saved.");
    await press(button(page, "Discard and close"));
    expect(closed).toBe(1);
    expect(host.sets()).toEqual([]);
  });

  it("is held open only by a refusal of the save it waited for, not by an older one still shown", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    let closed = 0;
    const page = await mount(
      <AppSettingsDialog bridge={host.bridge} hostLabel="Local" initialSection="capabilities" onClose={() => (closed += 1)} />,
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
const builtInPanel = (page: ParentNode) => page.querySelector<HTMLElement>(".rules-builtin");
const builtInText = (page: ParentNode) => page.querySelector<HTMLElement>(".rules-builtin-text");
const marked = (page: ParentNode, kind: string) => [...page.querySelectorAll(`.rules-builtin-text [data-line="${kind}"]`)].map((line) => line.textContent);

describe("the built-in instructions above the rules editor", () => {
  it("are folded until asked for, behind a button above the editor that names the block", async () => {
    const host = rulesHost({ all: "", roles: [] }, { builtIn: BUILT_IN });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);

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
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);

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
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => (closed += 1)} />);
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
      expect(page.querySelector("#settings-tab-rules")?.textContent).toBe("Default rules");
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
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
    expect(editor(page)?.value).toBe("A");
    for (const { key } of RULE_ENTRIES) {
      await press(entry(page, key));
      expect(builtInToggle(page)).toBeNull();
      expect(builtInPanel(page)).toBeNull();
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
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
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

// [OE-09] Architect and Advisor are one role with one ordinary block: typed in, staged, put back,
// cleared and saved as every other is, with nothing said of how its rules were kept before.
const ROLE = "Architect / Advisor";
/** Every block, and those a role a person can pick has. */
const KEYS = RULE_ENTRIES.map((one) => one.key);
const ROLE_KEYS = KEYS.filter((key) => key !== "all" && key !== "consensusCoordinator");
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
    const host = rulesHost({ all: "", roles: [{ role: "architect", text: ARCH }, { role: "reviewer", text: "R" }] });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
    // One block for the role, said in the list as any filled block is; none of an Advisor's own.
    expect(entry(page, "advisor")).toBeNull();
    expect(utf8Bytes(ARCH)).toBeGreaterThan(ARCH.length);
    expect(entry(page, "architect")?.getAttribute("aria-label")).toBe(`${ROLE}: filled, ${utf8Bytes(ARCH)} B of 2,500 B`);
    expect(entryShape(page, "architect")).toEqual(entryShape(page, "reviewer"));

    await press(entry(page, "architect"));
    expect(page.querySelector(".rules-editor h3")?.textContent).toBe(ROLE);
    expect(editor(page)?.getAttribute("aria-label")).toBe(`Rules for ${ROLE}`);
    expect(editor(page)?.value).toBe(ARCH);
    expect(editor(page)?.disabled).toBe(false);
    // Read, and not an edit.
    expect(keysWith(page, "dirty")).toEqual([]);
    expect(button(page, "Save")?.disabled).toBe(true);

    // Typed in, then put back as saved.
    await type(page, `${ARCH}\nAnd say which you would pick.`);
    expect(keysWith(page, "dirty")).toEqual(["architect"]);
    expect(rulesTab(page)?.textContent).toBe("Default rules1 unsaved");
    await press(button(page, "Revert"));
    expect(editor(page)?.value).toBe(ARCH);
    expect(keysWith(page, "dirty")).toEqual([]);

    // Cleared and saved: an empty text under the role's own name, and no other block named.
    await press(button(page, "Clear block"));
    expect(editor(page)?.value).toBe("");
    expect(page.querySelector(".rules-editor-foot .dialog-note")?.textContent).toBe("Empty: this block is cleared.");
    await press(button(page, "Save"));
    expect(host.sets()).toEqual([{ call: "globalRulesSet", roles: [{ role: "architect", text: "" }] }]);
    expect(page.querySelector(".rules-saved")?.textContent).toBe("Saved 1 block. New threads begin with these rules. Existing threads keep theirs.");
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

  it("is drawn as any other block, with no chooser, origin or earlier text, also where the host sends a backup of earlier rules", async () => {
    const rules: GlobalRules = { all: "", roles: [{ role: "architect", text: ARCH }, { role: "reviewer", text: "R" }] };
    const shapes: Record<string, { architect: string[]; reviewer: string[] }> = {};
    for (const [name, archive] of [["plain", undefined], ["backup", EARLIER]] as const) {
      const host = rulesHost(rules, { builtIn: ROLE_BUILT_IN, ...(archive ? { archive } : {}) });
      const page = await mount(<AppSettingsDialog key={name} bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
      // The list: eleven blocks, each line made of the same parts, and nothing on the page above them but the presets.
      expect([...page.querySelectorAll<HTMLElement>(".rules-entry")].map((one) => one.dataset.key)).toEqual(KEYS);
      expect(entryShape(page, "architect")).toEqual(entryShape(page, "reviewer"));
      expect(rulesPanel(page)?.querySelector(".rules-body")?.previousElementSibling?.className).toBe("rules-presets");

      // Whichever block is shown: nothing to choose between, nothing dated, nothing said aloud, and no word of the earlier texts.
      for (const key of KEYS) {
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
      expect(page.querySelector(".rules-saved")?.textContent).toBe("Saved 1 block. New threads begin with these rules. Existing threads keep theirs.");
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
    const start: GlobalRules = { all: "For all.", roles: ROLE_KEYS.map((role) => ({ role, text: `For ${role}.` })) };
    const host = rulesHost(start, { archive: EARLIER });
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
    expect(keysWith(page, "filled")).toEqual(["all", ...ROLE_KEYS]);
    const rest = ["all", ...ROLE_KEYS.filter((key) => key !== "architect")];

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

const connected: LinkState = { kind: "connected", hostVersion: "4.0.0-alpha.27", since: 1, host: HOST };
const gear = (page: ParentNode) => page.querySelector<HTMLButtonElement>('button[aria-label="App settings"]');

describe("the App settings gear in the top bar", () => {
  it("is enabled with no project open while a host is connected, and opens App settings on that host", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const page = await mount(<App link={linkIn(connected, host.request)} />);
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

  it("closes App settings on a new connection and reads the host afresh without the previous draft", async () => {
    const host = rulesHost({ all: "A", roles: [] });
    const link = linkIn(connected, host.request);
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
    const link = linkIn(connected, async (req) => {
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
    expect(page.textContent).not.toContain("Specmint");
  });

  it("after a switch to another machine, opens on that machine's host", async () => {
    let active = "local";
    const local = rulesHost({ all: "Local rules", roles: [] });
    const remote = rulesHost({ all: "Remote rules", roles: [] });
    const link = linkIn(connected, (req) => (active === "local" ? local.request(req) : remote.request(req)));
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
