// @vitest-environment jsdom
// Settings → Capabilities: native harness memory, plus Browser Use and Computer Use, each Native or
// ConsensFlow, saved the moment one is picked. Under a choice set to ConsensFlow, what that needs
// on this host and no more: the browser runtime's state with the one button that puts it right
// (the host installs it when the choice is made, m-5361 Choice B) and the way to the host's CF4
// browser; for the desktop, a note only where something is to be done.
//
// Then a row for each installed harness and a column for each capability: what it gets, and why
// and what to do only where it is not what was chosen. Never a mark on a cell that a check
// passed: the checks do not reach every harness alike. A harness that keeps its two integrations
// together is said once over the table, with Switch both where that is all it takes. Everything
// else the host found is under Details, and Run checks brings it all up to date: what the checks
// test, when they last ran, and what that run came to for each harness. Not drawn, and the host
// not asked, before the section is first shown.

import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { act, StrictMode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BrowserRuntimeState } from "../bindings/BrowserRuntimeState";
import type { BrowserRuntimeStatusView } from "../bindings/BrowserRuntimeStatusView";
import type { CapabilityKind } from "../bindings/CapabilityKind";
import type { DesktopReadinessView } from "../bindings/DesktopReadinessView";
import type { HarnessCapabilityRow } from "../bindings/HarnessCapabilityRow";
import type { HarnessNativeSource } from "../bindings/HarnessNativeSource";
import type { HostCapabilitiesView } from "../bindings/HostCapabilitiesView";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { Bridge } from "../host/bridge";
import { watchCapabilities } from "../host/capabilities";
import { FIXTURE_PROVISION_MS, fixtureLink } from "../host/fixture";
import { OFFERED_SETS, ruleSetsReply } from "../host/fixtureRules";
import { AppSettingsDialog } from "./dialogs/AppSettingsDialog";
import { CapabilitiesSection } from "./dialogs/CapabilitiesSection";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

let root: Root | null = null;
afterEach(() => {
  vi.useRealTimers();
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
  await settle();
}

/** Lets the host's answers land. */
async function settle(): Promise<void> {
  await act(async () => {
    await new Promise((done) => setTimeout(done, 0));
  });
}

async function press(target: HTMLElement | null | undefined): Promise<void> {
  expect(target).toBeTruthy();
  await act(async () => {
    target?.click();
  });
  await settle();
}

const HARNESSES = ["claude", "codex", "pi", "devin", "muse", "agy", "grok"] as const;
const KINDS: readonly CapabilityKind[] = ["browserUse", "computerUse"];
const MACHINE = "mac (macos/aarch64)";
/** What the host notes of every harness left to its own integration: nothing to act on. */
const NATIVE_NOTE = "Stop ends the terminal; it does not coordinate a harness's own tool.";

const row = (harness: string, capability: CapabilityKind, over: Partial<HarnessCapabilityRow> = {}): HarnessCapabilityRow => ({
  harness,
  capability,
  chosen: "native",
  effectiveIntegration: "native",
  machineLabel: MACHINE,
  state: "enabled",
  reason: "nativeNotProbed",
  needsRelaunch: false,
  detectedConflicts: [],
  ...over,
});

const CAPABILITY_OPS = ["hostCapabilitiesGet", "hostCapabilitiesSet", "hostCapabilitiesVerify", "hostBrowserProvision"] as const;
type CapabilitiesRequest = Extract<HostRequest, { op: (typeof CAPABILITY_OPS)[number] }>;
const aboutCapabilities = (req: HostRequest): req is CapabilitiesRequest => (CAPABILITY_OPS as readonly string[]).includes(req.op);

/** ConsensFlow's browser runtime as a host with all of it in place tells it: installed, matched, and Chrome for signed-in sessions. */
const READY_RUNTIME: BrowserRuntimeStatusView = {
  state: "ready",
  canAutoProvision: false,
  pinnedPlaywrightVersion: "1.66.0",
  installedPlaywrightVersion: "1.66.0",
  expectedChromiumRevision: "1259",
  installedChromiumRevision: "1259",
  persistentBrowserKind: "vendorSigned",
  persistentBrowserLabel: "Google Chrome",
  disposableVerified: false,
};
/** The same host before anything is installed, which it can install by itself. */
const MISSING_RUNTIME: BrowserRuntimeStatusView = {
  state: "missingRuntime",
  canAutoProvision: true,
  pinnedPlaywrightVersion: "1.66.0",
  expectedChromiumRevision: "1259",
  persistentBrowserKind: "vendorSigned",
  persistentBrowserLabel: "Google Chrome",
  disposableVerified: false,
};
/** A ready host that names no browser for signed-in sessions. */
const { persistentBrowserLabel: _unnamed, ...UNNAMED_RUNTIME } = READY_RUNTIME;
/** The host's own words (`cf-host`): of a runtime not installed, of one being installed, of a machine with no Node.js and what to do about it. */
const HOST_NOT_INSTALLED = "ConsensFlow's host-private browser runtime is not installed yet. Run setup from Host Settings to install it automatically.";
const HOST_INSTALLING = "Installing ConsensFlow's host-private browser runtime and Chrome for Testing.";
const HOST_NO_NODE = "Node.js 20 or newer was not found on this host.";
const NEEDS_NODE = "Install Node.js 20 or newer (including npm) on this host.";
/** What it says of the vendor's browser. */
const VENDOR_NOTICE = "Version 159. Runs in ConsensFlow's isolated host profile directory (never touches personal browser profiles).";

/**
 * A host that counts revisions for integration choices and keeps native memory separately.
 * It answers each of its requests with the whole view. `rows` says what its
 * table holds for the choices it has; `verified` is what a run of checks finds. Given a `runtime`, it
 * tells of ConsensFlow's browser runtime too, as a host that knows of one does: an install makes
 * it ready, and a run of checks on a ready one passes its disposable sessions. Given a `computer`, it
 * tells what its probe found of ConsensFlow's desktop control. It can be slow to answer (`hold`),
 * refuse (`refuseNext`), and change its runtime by itself (`become`). Its CF4 browser is idle,
 * and `others` holds what was asked of it besides the capabilities.
 */
function capabilitiesHost(
  opts: {
    rows?: (settings: HostCapabilitiesView["settings"]) => HarnessCapabilityRow[];
    verified?: (settings: HostCapabilitiesView["settings"]) => HarnessCapabilityRow[];
    facts?: Partial<Pick<HostCapabilitiesView, "hostPlatform" | "isHeadless" | "authBrowserSupported">>;
    settings?: Partial<HostCapabilitiesView["settings"]>;
    nativeMemoryEnabled?: boolean;
    runtime?: BrowserRuntimeStatusView;
    computer?: DesktopReadinessView;
  } = {},
) {
  const sent: CapabilitiesRequest[] = [];
  const others: string[] = [];
  let settings: HostCapabilitiesView["settings"] = { browserUse: "native", computerUse: "native", revision: 0, ...opts.settings };
  let nativeMemoryEnabled = opts.nativeMemoryEnabled ?? false;
  let runtime = opts.runtime;
  let verifiedAtMs: number | undefined;
  const plain = (now: HostCapabilitiesView["settings"]) =>
    HARNESSES.flatMap((harness) => KINDS.map((kind) => row(harness, kind, { chosen: now[kind], effectiveIntegration: now[kind], reason: now[kind] === "native" ? "nativeNotProbed" : "launchConfigured" })));
  const held = new Map<CapabilitiesRequest["op"], Promise<void>>();
  const refusals = new Map<CapabilitiesRequest["op"], string>();
  const view = (): HostCapabilitiesView => ({
    settings,
    nativeMemoryEnabled,
    rows: (verifiedAtMs !== undefined && opts.verified ? opts.verified : (opts.rows ?? plain))(settings),
    ...(verifiedAtMs !== undefined ? { verifiedAtMs } : {}),
    hostPlatform: "macos/aarch64",
    isHeadless: false,
    authBrowserSupported: true,
    ...opts.facts,
    ...(runtime ? { browserRuntime: runtime } : {}),
    ...(opts.computer ? { computerRuntime: opts.computer } : {}),
  });
  const request = async (req: HostRequest): Promise<HostResponse> => {
    if (req.op === "board") {
      // What the other two sections read.
      if (req.call.call === "ruleSetsList") {
        return { kind: "board", reply: ruleSetsReply(OFFERED_SETS) };
      }
      return { kind: "ok" };
    }
    if (!aboutCapabilities(req)) {
      others.push(req.op);
      return req.op === "browserAuthStatus" ? { kind: "browserAuth", session: { state: "idle", browserRunning: false, interactiveViewerAvailable: false, viewerTokenActive: false, updatedAtMs: 0 } } : { kind: "ok" };
    }
    sent.push(req);
    const gate = held.get(req.op);
    if (gate) await gate;
    const why = refusals.get(req.op);
    if (why !== undefined) {
      refusals.delete(req.op);
      return { kind: "error", code: "refused", message: why };
    }
    if (req.op === "hostCapabilitiesSet") {
      nativeMemoryEnabled = req.native_memory_enabled ?? nativeMemoryEnabled;
      if (req.browser_use !== undefined || req.computer_use !== undefined) {
        settings = { browserUse: req.browser_use ?? settings.browserUse, computerUse: req.computer_use ?? settings.computerUse, revision: settings.revision + 1 };
        verifiedAtMs = undefined;
      }
    }
    if (req.op === "hostCapabilitiesVerify") {
      verifiedAtMs = Date.UTC(2026, 11, 17, 12, 53, 7);
      runtime &&= { ...runtime, disposableVerified: runtime.state === "ready" };
    }
    if (req.op === "hostBrowserProvision") {
      const { manualPrerequisite: _, detail: __, ...rest } = runtime ?? MISSING_RUNTIME;
      // The install ends with a disposable self-test, and changes nothing of the browser signed-in sessions run in.
      runtime = { ...rest, state: "ready", canAutoProvision: false, installedPlaywrightVersion: "1.66.0", installedChromiumRevision: "1259", disposableVerified: true };
    }
    return { kind: "hostCapabilities", view: view() };
  };
  const bridge: Bridge = { onEvent: () => () => undefined, request };
  return {
    bridge,
    sent,
    others,
    settings: () => settings,
    /** Holds back the host's answers to this request (sent, not applied) until the returned function is called. */
    hold: (op: CapabilitiesRequest["op"]) => {
      let letGo = () => undefined as void;
      held.set(
        op,
        new Promise<void>((done) => {
          letGo = () => {
            held.delete(op);
            done();
          };
        }),
      );
      return () => letGo();
    },
    refuseNext: (op: CapabilitiesRequest["op"], why: string) => void refusals.set(op, why),
    /** The host's runtime comes to another state by itself, as when an install started elsewhere ends. */
    become: (change: Partial<BrowserRuntimeStatusView>) => {
      runtime = { ...(runtime ?? MISSING_RUNTIME), ...change };
    },
  };
}

/** A Mac at its screen with ConsensFlow's engine in place: Accessibility granted, Screen Recording not. */
const MAC_READY: DesktopReadinessView = {
  sessionClass: "macos-aqua",
  engineAvailable: true,
  engineName: "cf-desktop",
  engineVersion: "1.4.1",
  semanticSupported: true,
  imageSupported: false,
  inputSupported: true,
  accessibilityGranted: true,
  screenRecordingGranted: false,
  responsibleApp: "ConsensFlow.app",
  evidenceLevel: "probe-only",
  relaunchRequired: false,
};
/** The same Mac before Accessibility is granted, in the host's words for it. */
const MAC_DENIED: DesktopReadinessView = {
  ...MAC_READY,
  semanticSupported: false,
  inputSupported: false,
  accessibilityGranted: false,
  reason: "Accessibility is not granted to ConsensFlow.app.",
  remediation: "Open System Settings → Privacy & Security → Accessibility and switch on ConsensFlow.app.",
};
/** A Windows host started as a service: no desktop in its session, whatever is installed. */
const SESSION_0: DesktopReadinessView = {
  sessionClass: "windows-session-0",
  engineAvailable: false,
  engineName: "cf-desktop",
  engineVersion: "1.4.1",
  semanticSupported: false,
  imageSupported: false,
  inputSupported: false,
  evidenceLevel: "probe-only",
  relaunchRequired: false,
  reason: "The host runs in Session 0, which has no interactive desktop.",
  remediation: "Run the ConsensFlow host in your signed-in session (User mode) instead of at boot.",
};
/** What a host built without an engine tells (`cf-host`'s own words). */
const NO_ENGINE: DesktopReadinessView = {
  sessionClass: "macos-aqua",
  engineAvailable: false,
  engineName: "none",
  semanticSupported: false,
  imageSupported: false,
  inputSupported: false,
  evidenceLevel: "probe-only",
  relaunchRequired: false,
  reason: "ConsensFlow Computer Use engine adapter is not installed in this build yet.",
  remediation: "Use Native Computer Use or wait for the Computer Use adapter.",
};

const tab = (page: ParentNode) => page.querySelector<HTMLButtonElement>("#settings-tab-capabilities");
const panel = (page: ParentNode) => page.querySelector<HTMLElement>("#settings-panel-capabilities");
const button = (page: ParentNode, words: string) => [...page.querySelectorAll<HTMLButtonElement>("button")].find((one) => one.textContent?.trim() === words);
/** What there is to press in the section, in the order it stands. */
const buttonsOf = (page: ParentNode) => [...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => one.textContent);
const option = (page: ParentNode, kind: CapabilityKind, mode: "native" | "consensflow") =>
  page.querySelector<HTMLInputElement>(`.capability-choice[data-capability="${kind}"] input[value="${mode}"]`);
const memoryCard = (page: ParentNode) => page.querySelector<HTMLFieldSetElement>('fieldset[data-capability="nativeMemory"]');
const memoryOption = (page: ParentNode, mode: "off" | "native") => memoryCard(page)?.querySelector<HTMLInputElement>(`input[value="${mode}"]`);
/** Whether a choice says it takes no pick now. It stays in reach of the keyboard all the same. */
const locked = (input: HTMLInputElement | null | undefined) => input?.getAttribute("aria-disabled") === "true";
/** The harnesses the table has a row for, as the host named them. */
const harnessesOf = (page: ParentNode) => [...page.querySelectorAll<HTMLElement>(".capability-row[data-harness]")].map((one) => one.dataset.harness);
const harnessOf = (page: ParentNode, harness: string) => page.querySelector<HTMLElement>(`.capability-row[data-harness="${harness}"]`);
const cellOf = (page: ParentNode, harness: string, kind: CapabilityKind) => harnessOf(page, harness)?.querySelector<HTMLElement>(`.capability-cell[data-capability="${kind}"]`);
/** What a cell says, part by part: the integration, why it is not what was chosen, and what to do. */
const saidIn = (cell: ParentNode | null | undefined) => ({
  integration: cell?.querySelector(".capability-integration")?.textContent ?? null,
  problem: cell?.querySelector(".capability-problem")?.textContent ?? null,
  fix: cell?.querySelector(".capability-fix")?.textContent ?? null,
});
const alertOf = (page: ParentNode) => panel(page)?.querySelector('[role="alert"]')?.textContent ?? null;
const statusOf = (page: ParentNode) => panel(page)?.querySelector('.settings-foot [role="status"]')?.textContent ?? null;
const opsOf = (host: ReturnType<typeof capabilitiesHost>) => host.sent.map((one) => one.op);
/** What a choice set to ConsensFlow needs on this host: under the choice, and absent while nothing is to be said. */
const readiness = (page: ParentNode, kind: CapabilityKind) => page.querySelector<HTMLElement>(`.capability-choice[data-capability="${kind}"] .capability-readiness`);
const chipOf = (page: ParentNode, kind: CapabilityKind) => readiness(page, kind)?.querySelector<HTMLElement>(".capability-chip");
/** The host's own words under a choice, and what it says to do. */
const hostSaid = (page: ParentNode, kind: CapabilityKind) => readiness(page, kind)?.querySelector(".capability-said")?.textContent ?? null;
const fixesOf = (page: ParentNode, kind: CapabilityKind) => [...(readiness(page, kind)?.querySelectorAll(".capability-fix") ?? [])].map((one) => one.textContent);
const coupledOf = (page: ParentNode) => [...page.querySelectorAll<HTMLElement>(".capability-coupled")];
const details = (page: ParentNode) => page.querySelector<HTMLDetailsElement>(".capability-diagnostics");
/** One entry under Details, by what it is of, as the lines it holds. */
const diagnostic = (page: ParentNode, of: "host" | "browser" | "desktop" | "notes" | "checks") => details(page)?.querySelector<HTMLElement>(`[data-diagnostic="${of}"] dd`) ?? null;
const linesOf = (entry: ParentNode | null) => [...(entry?.querySelectorAll(":scope > p") ?? [])].map((one) => one.textContent);
const signedIn = (page: ParentNode) => diagnostic(page, "browser")?.querySelector<HTMLElement>(".persistent-browser");
const INSTALLING = "Installing ConsensFlow browser runtime on Local…";
const PROBES = "Local probes of disposable browser automation, desktop readiness and harness launch surfaces: no model calls, no tab inspection, no OS prompts. What they reach differs by harness.";
/** No cell of the table, nor anything else in the section, carries a mark that a check passed. */
const ticks = (page: ParentNode) => [...(panel(page)?.querySelectorAll<HTMLElement>(".capability-table *") ?? [])].filter((one) => /verified|✓|passed/i.test(`${one.className} ${one.textContent}`));
/** What the last run of checks came to, harness by harness, as Details says it. */
const coverage = (page: ParentNode) => [...(diagnostic(page, "checks")?.querySelectorAll<HTMLElement>("[data-check]") ?? [])].map((one) => one.textContent);

/** Settings, opened on Rules, then brought to Capabilities. */
async function openCapabilities(host: ReturnType<typeof capabilitiesHost>, props: Partial<React.ComponentProps<typeof AppSettingsDialog>> = {}): Promise<HTMLElement> {
  const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} {...props} />);
  await press(tab(page));
  return page;
}

/** Takes the page down, so another can be drawn in the same test. */
function clear(): void {
  act(() => root?.unmount());
  document.body.replaceChildren();
}

describe("Settings → Capabilities", () => {
  it("is not drawn, and the host not asked, before it is first shown", async () => {
    const host = capabilitiesHost();
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" onClose={() => undefined} />);
    expect([...page.querySelectorAll('[role="tab"]')].map((one) => one.textContent)).toEqual([
      "Rules",
      "Default team",
      "Default Counsel & Consensus",
      "Capabilities",
      "Quota",
    ]);
    expect(panel(page)?.hidden).toBe(true);
    expect(panel(page)?.childElementCount).toBe(0);
    expect(host.sent).toEqual([]);

    await press(tab(page));
    expect(tab(page)?.getAttribute("aria-selected")).toBe("true");
    expect(panel(page)?.hidden).toBe(false);
    expect(host.sent).toEqual([{ op: "hostCapabilitiesGet" }]);
    expect(panel(page)?.querySelector(".settings-panel-title")?.textContent).toBe("Capabilities");

    // Read once: looking at another section and back asks nothing more.
    await press(page.querySelector<HTMLButtonElement>("#settings-tab-rules"));
    await press(tab(page));
    expect(host.sent).toEqual([{ op: "hostCapabilitiesGet" }]);
  });

  it("opens on Capabilities when asked to, reading them at once", async () => {
    const host = capabilitiesHost();
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" initialSection="capabilities" onClose={() => undefined} />);
    expect(tab(page)?.getAttribute("aria-selected")).toBe("true");
    expect(host.sent).toEqual([{ op: "hostCapabilitiesGet" }]);
    expect(cellOf(page, "claude", "browserUse")).not.toBeNull();
  });

  it("keeps what it read when the connection drops for a moment, and takes no change meanwhile", async () => {
    const host = capabilitiesHost();
    const page = await openCapabilities(host);
    await show(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" connected={false} onClose={() => undefined} />);
    expect(cellOf(page, "claude", "browserUse")).not.toBeNull();
    expect(locked(option(page, "browserUse", "consensflow"))).toBe(true);
    expect(button(page, "Run checks")?.disabled).toBe(true);
    expect(panel(page)?.querySelector(".settings-foot-status")?.textContent).toContain("Not connected to the host");
    // A pick made all the same is not sent to a host that is not there, and is not shown as made.
    await press(option(page, "browserUse", "consensflow"));
    expect(option(page, "browserUse", "native")?.checked).toBe(true);
    expect(host.sent).toEqual([{ op: "hostCapabilitiesGet" }]);
    await show(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" connected onClose={() => undefined} />);
    expect(locked(option(page, "browserUse", "consensflow"))).toBe(false);
    expect(button(page, "Run checks")?.disabled).toBe(false);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesGet"]);
  });

  it("offers Native or ConsensFlow for each of the two integrations", async () => {
    const host = capabilitiesHost();
    const page = await openCapabilities(host);
    const choices = [...page.querySelectorAll<HTMLFieldSetElement>(".capability-choices .capability-choice")];
    expect(choices.map((one) => one.querySelector("legend")?.textContent)).toEqual(["Browser Use", "Computer Use"]);
    for (const choice of choices) {
      expect([...choice.querySelectorAll(".capability-option")].map((one) => one.textContent)).toEqual(["Native", "ConsensFlow"]);
      expect([...choice.querySelectorAll<HTMLInputElement>('input[type="radio"]')].map((one) => [one.value, one.checked])).toEqual([
        ["native", true],
        ["consensflow", false],
      ]);
      // Left to the harnesses: one line of what that means, and nothing of ConsensFlow's own.
      expect(choice.querySelector(".capability-readiness")).toBeNull();
    }
    expect(choices.map((one) => one.querySelector(".capability-meaning")?.textContent)).toEqual(["Each harness keeps its own browser tools.", "Each harness keeps its own desktop control."]);
    // No engine, transport or test-framework picker, no key to type, nothing per project or agent.
    expect(panel(page)?.querySelectorAll("select, textarea")).toHaveLength(0);
    expect(panel(page)?.querySelectorAll("input")).toHaveLength(6);
    expect(panel(page)?.querySelectorAll('input:not([type="radio"])')).toHaveLength(0);
    expect(buttonsOf(page)).toEqual(["Run checks"]);
    expect(panel(page)?.textContent).not.toMatch(/api key|engine picker|transport/i);
  });

  it("names the host once, in the head of Settings: the section repeats neither it nor the machine", async () => {
    const page = await openCapabilities(capabilitiesHost({ runtime: READY_RUNTIME, computer: MAC_READY, settings: { browserUse: "consensflow", computerUse: "consensflow" } }));
    expect(page.querySelector(".settings-head")?.textContent).toContain("Host: Local");
    const section = page.querySelector(".capabilities");
    // Nothing shown before Details is opened names it: not as a pill, a strip of facts, or a column.
    const shown = [...(section?.children ?? [])].filter((one) => one !== details(page)).map((one) => one.textContent).join(" ");
    expect(shown).not.toContain("Local");
    expect(shown).not.toContain(MACHINE);
    expect(shown).not.toContain("macos/aarch64");
    expect(section?.querySelector(".browser-host")).toBeNull();
  });

  it("saves a choice the moment it is picked, sending that one choice, and shows what the host then holds", async () => {
    const host = capabilitiesHost();
    const said: string[] = [];
    const page = await openCapabilities(host, { onSaid: (words) => said.push(words) });

    await press(option(page, "browserUse", "consensflow"));
    expect(host.sent.at(-1)).toEqual({ op: "hostCapabilitiesSet", browser_use: "consensflow" });
    expect(host.settings()).toEqual({ browserUse: "consensflow", computerUse: "native", revision: 1 });
    expect(option(page, "browserUse", "consensflow")?.checked).toBe(true);
    expect(option(page, "computerUse", "native")?.checked).toBe(true);
    expect(statusOf(page)).toBe("Saved. Browser Use on Local is now ConsensFlow.");
    expect(diagnostic(page, "host")?.textContent).toContain("settings revision 1");
    // The table is the host's, as it answered the save.
    expect(saidIn(cellOf(page, "claude", "browserUse")).integration).toBe("ConsensFlow");
    expect(saidIn(cellOf(page, "claude", "computerUse")).integration).toBe("Native");

    await press(option(page, "computerUse", "consensflow"));
    expect(host.sent.at(-1)).toEqual({ op: "hostCapabilitiesSet", computer_use: "consensflow" });
    expect(statusOf(page)).toBe("Saved. Computer Use on Local is now ConsensFlow.");

    await press(option(page, "browserUse", "native"));
    expect(host.sent.at(-1)).toEqual({ op: "hostCapabilitiesSet", browser_use: "native" });
    expect(host.settings()).toEqual({ browserUse: "native", computerUse: "consensflow", revision: 3 });
    expect(said).toEqual(["Browser Use on Local is now ConsensFlow.", "Computer Use on Local is now ConsensFlow.", "Browser Use on Local is now Native."]);
    expect(host.sent.map((one) => one.op)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet", "hostCapabilitiesSet", "hostCapabilitiesSet"]);
  });

  it("shows the choice as picked while it is saved, and lets nothing else be sent meanwhile", async () => {
    const host = capabilitiesHost();
    const page = await openCapabilities(host);
    const letGo = host.hold("hostCapabilitiesSet");
    const picked = option(page, "browserUse", "consensflow");
    picked?.focus();
    await press(picked);
    const choice = page.querySelector('.capability-choice[data-capability="browserUse"]');
    expect(choice?.getAttribute("aria-busy")).toBe("true");
    expect(choice?.querySelector(".capability-meaning")?.textContent).toBe("Saving…");
    expect(picked?.checked).toBe(true);
    const options = [...page.querySelectorAll<HTMLInputElement>(".capability-option input")];
    expect(options.every(locked)).toBe(true);
    // Said to take no pick, yet none is made unusable: the keyboard stays where the owner left it.
    expect(options.some((one) => one.disabled)).toBe(false);
    expect(document.activeElement).toBe(picked);
    expect(button(page, "Run checks")?.disabled).toBe(true);
    // What is picked meanwhile is neither sent nor shown as picked.
    await press(option(page, "computerUse", "consensflow"));
    await press(option(page, "browserUse", "native"));
    expect(option(page, "computerUse", "native")?.checked).toBe(true);
    expect(picked?.checked).toBe(true);
    letGo();
    await settle();
    expect(choice?.getAttribute("aria-busy")).toBeNull();
    expect(options.some(locked)).toBe(false);
    expect(document.activeElement).toBe(picked);
    expect(host.sent.map((one) => one.op)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet"]);
  });

  it("says why the host refused a choice, and shows the one it still holds", async () => {
    const host = capabilitiesHost();
    const said: string[] = [];
    const page = await openCapabilities(host, { onSaid: (words) => said.push(words) });
    host.refuseNext("hostCapabilitiesSet", "the board is busy with an update");
    await press(option(page, "computerUse", "consensflow"));
    expect(alertOf(page)).toBe("Not saved: the board is busy with an update");
    expect(statusOf(page)).toBe("");
    expect(option(page, "computerUse", "native")?.checked).toBe(true);
    expect(option(page, "computerUse", "consensflow")?.checked).toBe(false);
    expect(diagnostic(page, "host")?.textContent).toContain("settings revision 0");
    expect(said).toEqual([]);

    // Picked again, it is sent again, and what was said of the refusal is over.
    await press(option(page, "computerUse", "consensflow"));
    expect(alertOf(page)).toBeNull();
    expect(option(page, "computerUse", "consensflow")?.checked).toBe(true);
    expect(statusOf(page)).toBe("Saved. Computer Use on Local is now ConsensFlow.");
  });

  it("shows why the capabilities could not be read, and reads them again when asked", async () => {
    const host = capabilitiesHost();
    host.refuseNext("hostCapabilitiesGet", "capability settings are not wired on this host yet");
    const page = await openCapabilities(host);
    expect(panel(page)?.textContent).toContain("The capabilities could not be read");
    expect(alertOf(page)).toBe("capability settings are not wired on this host yet");
    expect(panel(page)?.querySelector("input")).toBeNull();
    expect(button(panel(page) as HTMLElement, "Run checks")).toBeUndefined();

    await press(button(page, "Try again"));
    expect(host.sent).toEqual([{ op: "hostCapabilitiesGet" }, { op: "hostCapabilitiesGet" }]);
    expect(alertOf(page)).toBeNull();
    expect(harnessesOf(page)).toHaveLength(HARNESSES.length);
  });

  it("waits, at Close, for a choice that is sent and not answered, then closes", async () => {
    const host = capabilitiesHost();
    let closed = 0;
    const page = await openCapabilities(host, { onClose: () => (closed += 1) });
    const letGo = host.hold("hostCapabilitiesSet");
    await press(option(page, "browserUse", "consensflow"));
    await press(button(page, "Close"));
    expect(closed).toBe(0);
    expect(page.querySelector('.settings-leave[data-saving="true"]')?.textContent).toContain("Saving the capabilities… App settings closes as soon as the host has answered.");
    letGo();
    await settle();
    expect(closed).toBe(1);
    expect(host.settings().browserUse).toBe("consensflow");
  });

  it("stays, on Capabilities with the host's words, when the choice it waited for is refused", async () => {
    const host = capabilitiesHost();
    let closed = 0;
    const page = await openCapabilities(host, { onClose: () => (closed += 1) });
    const letGo = host.hold("hostCapabilitiesSet");
    host.refuseNext("hostCapabilitiesSet", "this host's settings are read-only");
    await press(option(page, "computerUse", "consensflow"));
    await press(page.querySelector<HTMLButtonElement>("#settings-tab-rules"));
    await press(button(page, "Close"));
    expect(closed).toBe(0);
    letGo();
    await settle();
    expect(closed).toBe(0);
    expect(page.querySelector(".settings-leave")).toBeNull();
    expect(tab(page)?.getAttribute("aria-selected")).toBe("true");
    expect(alertOf(page)).toBe("Not saved: this host's settings are read-only");
    // Nothing is pending now: Close closes.
    await press(button(page, "Close"));
    expect(closed).toBe(1);
  });
});

describe("Settings → Capabilities: what each harness uses", () => {
  it("has one row for each installed harness, and three columns: the harness, Browser, Computer", async () => {
    const host = capabilitiesHost({ rows: (now) => HARNESSES.flatMap((harness) => KINDS.map((kind) => row(harness, kind, { chosen: now[kind], remediation: NATIVE_NOTE }))) });
    const page = await openCapabilities(host);
    const table = page.querySelector(".capability-table");
    expect(table?.getAttribute("role")).toBe("table");
    expect([...(table?.querySelectorAll('[role="columnheader"]') ?? [])].map((one) => one.textContent)).toEqual(["Harness", "Browser", "Computer"]);
    expect(table?.querySelectorAll('[role="row"]')).toHaveLength(8);
    expect([...(table?.querySelectorAll('[role="rowheader"]') ?? [])].map((one) => one.textContent)).toEqual(["Claude Code", "Codex", "Pi", "Devin", "Muse Code", "Antigravity", "Grok Build"]);
    for (const harness of HARNESSES) {
      expect(harnessOf(page, harness)?.querySelectorAll('[role="cell"]')).toHaveLength(2);
      for (const kind of KINDS) {
        // What it gets, and no more: nothing is wrong, so nothing is explained.
        expect(saidIn(cellOf(page, harness, kind))).toEqual({ integration: "Native", problem: null, fix: null });
        expect(cellOf(page, harness, kind)?.dataset.attention).toBeUndefined();
      }
    }
    expect(page.querySelector(".capability-relaunch")).toBeNull();
    expect(page.querySelector(".capability-absent")).toBeNull();
    expect(coupledOf(page)).toEqual([]);
  });

  it("draws no strip of facts, no machine column, no legend of states, and no words on a row that needs none", async () => {
    const host = capabilitiesHost({ rows: (now) => HARNESSES.flatMap((harness) => KINDS.map((kind) => row(harness, kind, { chosen: now[kind], remediation: NATIVE_NOTE }))) });
    const page = await openCapabilities(host);
    expect(page.querySelector(".capability-facts, .capability-legend, .capability-machine, .capability-runtime, .capability-state, table")).toBeNull();
    const table = page.querySelector(".capability-table")?.textContent ?? "";
    expect(table).not.toContain(MACHINE);
    expect(table).not.toMatch(/Enabled|Unverified|Unsupported|Machine|Status/);
    // What the host notes of a harness left alone is no warning: it is kept for Details.
    expect(table).not.toContain(NATIVE_NOTE);
    expect(panel(page)?.textContent).not.toContain("What to do");
    expect(panel(page)?.textContent).not.toContain("Nothing local and free can prove it works");
    expect(linesOf(diagnostic(page, "notes"))).toEqual([`Claude Code, Codex, Pi, Devin, Muse Code, Antigravity and Grok Build: ${NATIVE_NOTE}`]);
  });

  it("names the harnesses that are not installed in one quiet line, with no row of their own", async () => {
    const absent = (harness: string) => harness === "muse" || harness === "agy";
    const host = capabilitiesHost({
      rows: (now) =>
        HARNESSES.flatMap((harness) =>
          KINDS.map((kind) =>
            absent(harness)
              ? row(harness, kind, { chosen: now[kind], effectiveIntegration: "none", state: "unsupported", reason: "harnessNotInstalled", remediation: `Install ${harness} on this host to enable this harness.` })
              : row(harness, kind, { chosen: now[kind] }),
          ),
        ),
    });
    const page = await openCapabilities(host);
    expect(harnessesOf(page)).toEqual(["claude", "codex", "pi", "devin", "grok"]);
    expect(page.querySelector(".capability-absent")?.textContent).toBe("Not installed: Muse Code, Antigravity");
    // Nothing to do about them is urged, here or under Details.
    expect(panel(page)?.textContent).not.toContain("to enable this harness");
    await press(button(page, "Run checks"));
    expect(statusOf(page)).toBe("Checks complete. Nothing needs attention.");
  });

  it("shows what a harness gets as ConsensFlow, Native, or a dash where it has none of its own", async () => {
    const host = capabilitiesHost({
      rows: () => [
        row("claude", "browserUse", { chosen: "consensflow", effectiveIntegration: "consensflow", reason: "launchConfigured" }),
        row("claude", "computerUse"),
        row("pi", "browserUse", { chosen: "consensflow", effectiveIntegration: "consensflow", reason: "launchConfigured" }),
        row("pi", "computerUse", { effectiveIntegration: "none", state: "unsupported", reason: "noNativeIntegration" }),
      ],
    });
    const page = await openCapabilities(host);
    expect(saidIn(cellOf(page, "claude", "browserUse")).integration).toBe("ConsensFlow");
    expect(saidIn(cellOf(page, "claude", "computerUse")).integration).toBe("Native");
    // Nothing of its own, and Native chosen: nothing is there, and nothing is wrong.
    const none = cellOf(page, "pi", "computerUse");
    expect(saidIn(none)).toEqual({ integration: "—", problem: null, fix: null });
    expect(none?.querySelector(".capability-none")?.textContent).toBe("none of its own");
    expect(none?.dataset.attention).toBeUndefined();
    // A row the host left out is a dash too.
    const partial = capabilitiesHost({ rows: () => [row("claude", "browserUse")] });
    clear();
    const other = await openCapabilities(partial);
    expect(harnessOf(other, "claude")?.querySelectorAll('[role="cell"]')).toHaveLength(2);
    expect([...(harnessOf(other, "claude")?.querySelectorAll(".capability-integration") ?? [])].map((one) => one.textContent)).toEqual(["Native", "—"]);
  });

  // What a run of checks finds on a host set to ConsensFlow for both: every kind of row, with what the host says of each.
  const verified = (): HarnessCapabilityRow[] => [
    row("claude", "browserUse", { chosen: "consensflow", effectiveIntegration: "consensflow", state: "working", reason: "verified", needsRelaunch: true }),
    row("claude", "computerUse", { chosen: "consensflow", effectiveIntegration: "consensflow", state: "enabled", reason: "launchConfigured" }),
    row("codex", "browserUse", {
      chosen: "consensflow",
      state: "unavailable",
      reason: "nativeCoupledReplacementNotReady",
      remediation: "Codex bundles Browser Use and Computer Use together and stays Native until both ConsensFlow replacements are ready and selected.",
      needsRelaunch: true,
    }),
    row("codex", "computerUse", { chosen: "consensflow", state: "unavailable", reason: "engineMissing", remediation: "Reviewed ConsensFlow Computer Use engine (agent-desktop) is not installed on this host." }),
    row("pi", "browserUse", { chosen: "consensflow", effectiveIntegration: "consensflow", state: "unverified", reason: "surfaceNotProbed", remediation: "Pi's own browser server still starts with it, and is not used." }),
    row("pi", "computerUse", {
      chosen: "consensflow",
      state: "unavailable",
      reason: "personalServerNotDisableable",
      remediation: "Set enabled: false for cua-driver in Pi's mcp.json, or keep Native.",
      detectedConflicts: ["mcp:cua-driver"],
    }),
    row("devin", "browserUse", { chosen: "consensflow", effectiveIntegration: "consensflow", state: "unverified", reason: "surfaceNotProbed" }),
    row("devin", "computerUse", { chosen: "consensflow", effectiveIntegration: "none", state: "unsupported", reason: "noDisplay", remediation: "Run the host in a session with a display." }),
    row("muse", "browserUse", { chosen: "consensflow", effectiveIntegration: "none", state: "unsupported", reason: "harnessNotInstalled", remediation: "Install Muse Code on this host to enable this harness." }),
    row("muse", "computerUse", { chosen: "consensflow", effectiveIntegration: "none", state: "unsupported", reason: "harnessNotInstalled" }),
    row("agy", "browserUse", { chosen: "consensflow", effectiveIntegration: "consensflow", state: "working", reason: "verified" }),
    // A reason this window has no words for is shown as the host wrote it.
    row("agy", "computerUse", { chosen: "consensflow", state: "unavailable", reason: "Its launcher is pinned by policy.", remediation: "Ask whoever manages this machine." }),
    row("grok", "browserUse", { chosen: "consensflow", effectiveIntegration: "consensflow", state: "working", reason: "verified" }),
    row("grok", "computerUse", {
      chosen: "consensflow",
      state: "unavailable",
      reason: "personalServerNotDisableable",
      remediation: "Remove my-cua from Grok Build's own settings, or keep Native.",
      detectedConflicts: ["mcp:my-cua"],
    }),
  ];
  const bothChosen = { browserUse: "consensflow", computerUse: "consensflow" } as const;

  it("runs the host's local probes at Run checks, brings the table and the time up to date, and says in a line that the checks are complete and what they found", async () => {
    const host = capabilitiesHost({ verified, settings: bothChosen });
    const page = await openCapabilities(host);
    const run = button(page, "Run checks");
    expect(run?.className).toBe("primary-button");
    // Named for what it does: nothing in the section says Verify, or that anything is verified.
    expect(panel(page)?.textContent).not.toMatch(/verif/i);
    // What the checks test is said under Details, and read out with the button.
    expect(document.getElementById(run?.getAttribute("aria-describedby") ?? "")?.textContent).toBe(PROBES);
    expect(linesOf(diagnostic(page, "checks"))).toEqual([PROBES, "Not run since host start."]);
    expect(coverage(page)).toEqual([]);

    const letGo = host.hold("hostCapabilitiesVerify");
    await press(run);
    // The host is asked as it always was.
    expect(host.sent.at(-1)).toEqual({ op: "hostCapabilitiesVerify" });
    expect(button(page, "Running checks…")?.disabled).toBe(true);
    expect(locked(option(page, "browserUse", "consensflow"))).toBe(true);
    letGo();
    await settle();

    expect(button(page, "Run checks")?.disabled).toBe(false);
    expect(diagnostic(page, "checks")?.querySelector("time")?.getAttribute("datetime")).toBe("2026-12-17T12:53:07.000Z");
    expect(linesOf(diagnostic(page, "checks"))[1]).toMatch(/^Last run .+\.$/);
    expect(diagnostic(page, "checks")?.textContent).not.toContain("Not run since host start");
    // Codex twice, Pi, Devin, Antigravity and Grok Build; what is not installed is not counted.
    expect(statusOf(page)).toBe("Checks complete. 6 need attention.");
    expect(harnessesOf(page)).toEqual(["claude", "codex", "pi", "devin", "agy", "grok"]);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesVerify"]);
    expect(panel(page)?.textContent).not.toMatch(/verif/i);
  });

  it("counts one row that needs attention as one", async () => {
    const one = (): HarnessCapabilityRow[] => [
      row("claude", "browserUse", { chosen: "consensflow", effectiveIntegration: "consensflow", state: "working", reason: "verified" }),
      row("claude", "computerUse", { chosen: "consensflow", state: "unavailable", reason: "engineMissing" }),
    ];
    const page = await openCapabilities(capabilitiesHost({ verified: one, settings: bothChosen }));
    await press(button(page, "Run checks"));
    expect(statusOf(page)).toBe("Checks complete. 1 needs attention.");
  });

  it("puts no mark on a cell that a check passed, before a run or after: a cell says what the harness gets, and no more where that is what was chosen", async () => {
    const host = capabilitiesHost({ verified, settings: bothChosen });
    const page = await openCapabilities(host);
    expect(ticks(page)).toEqual([]);
    await press(button(page, "Run checks"));
    expect(ticks(page)).toEqual([]);
    // A row whose probe passed, one no probe reaches, and one not checked: each said alike, as what it gets.
    for (const [harness, kind] of [["claude", "browserUse"], ["agy", "browserUse"], ["pi", "browserUse"], ["claude", "computerUse"]] as const) {
      const cell = cellOf(page, harness, kind);
      expect(saidIn(cell)).toEqual({ integration: "ConsensFlow", problem: null, fix: null });
      expect(cell?.querySelector(".capability-cell-body")?.textContent).toBe("ConsensFlow");
    }
    const sheet = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../styles/capabilities.css"), "utf8");
    expect(sheet).not.toMatch(/verified|✓/);
  });

  it("says under Details what the run came to for each harness, in full: what passed, what no probe reaches and why, and what was not checked", async () => {
    const host = capabilitiesHost({ verified, settings: bothChosen });
    const page = await openCapabilities(host);
    await press(button(page, "Run checks"));
    // Inside Details, closed until asked for: not on the table, and not beside the button.
    expect(details(page)?.open).toBe(false);
    expect(coverage(page)).toEqual([
      "Claude Code: Browser passed · Computer not checked",
      "Codex: Browser not available · Computer not available",
      "Pi: Browser not covered (its launch surface was not probed) · Computer not available",
      "Devin: Browser not covered (its launch surface was not probed) · Computer not supported",
      "Antigravity: Browser passed · Computer not available",
      "Grok Build: Browser passed · Computer not available",
    ]);
    expect(linesOf(diagnostic(page, "checks")).slice(0, 1)).toEqual([PROBES]);
  });

  it("says that a harness's own integration is never probed, and shows a state it has no words for as the host wrote it", async () => {
    const rows = (): HarnessCapabilityRow[] => [
      row("claude", "browserUse", { state: "unverified", reason: "nativeNotProbed" }),
      row("claude", "computerUse", { state: "unverified", reason: "a reason of a newer host" }),
      row("codex", "browserUse", { state: "probing" as HarnessCapabilityRow["state"], reason: "x" }),
    ];
    const page = await openCapabilities(capabilitiesHost({ verified: rows }));
    await press(button(page, "Run checks"));
    expect(coverage(page)).toEqual(["Claude Code: Browser not covered (a harness's own is never probed) · Computer not covered", "Codex: Browser probing"]);
  });

  it("says nothing of coverage once a choice is changed: what the checks found was of the choices they were run for", async () => {
    const host = capabilitiesHost({ verified });
    const page = await openCapabilities(host);
    await press(button(page, "Run checks"));
    expect(coverage(page)).not.toEqual([]);
    await press(option(page, "browserUse", "consensflow"));
    expect(coverage(page)).toEqual([]);
    expect(linesOf(diagnostic(page, "checks"))).toEqual([PROBES, "Not run since host start."]);
  });

  it("says why, and what to do, only where a harness does not get what was chosen", async () => {
    const host = capabilitiesHost({ verified, settings: bothChosen });
    const page = await openCapabilities(host);
    await press(button(page, "Run checks"));

    // A harness's own obstacle: named in a few words, with the host's way out of it.
    const pi = cellOf(page, "pi", "computerUse");
    expect(pi?.dataset.attention).toBe("true");
    expect(saidIn(pi)).toEqual({ integration: "Native", problem: "A server of its own cannot be switched off", fix: "Set enabled: false for cua-driver in Pi's mcp.json, or keep Native." });
    // The host's own obstacle is named, and what to do about it is said once, beside the choice.
    expect(saidIn(cellOf(page, "codex", "computerUse"))).toEqual({ integration: "Native", problem: "Engine not installed", fix: null });
    expect(saidIn(cellOf(page, "devin", "computerUse"))).toEqual({ integration: "—", problem: "No display to control", fix: null });
    // A bundle is named for what it is kept with, and explained once, over the table.
    expect(saidIn(cellOf(page, "codex", "browserUse"))).toEqual({ integration: "Native", problem: "Kept with its Computer Use", fix: null });
    // A reason this window has no words for, as the host wrote it.
    expect(saidIn(cellOf(page, "agy", "computerUse"))).toEqual({ integration: "Native", problem: "Its launcher is pinned by policy.", fix: "Ask whoever manages this machine." });

    const quiet = [...page.querySelectorAll<HTMLElement>(".capability-cell")].filter((one) => one.dataset.attention === undefined);
    expect(quiet).toHaveLength(6);
    expect(quiet.every((one) => one.querySelector(".capability-problem, .capability-fix") === null)).toBe(true);
    // No "What to do:" in yellow, anywhere.
    expect(panel(page)?.textContent).not.toContain("What to do");
  });

  it("keeps under Details what the host notes of a row that is not shown in it", async () => {
    const host = capabilitiesHost({ verified, settings: bothChosen });
    const page = await openCapabilities(host);
    await press(button(page, "Run checks"));
    expect(linesOf(diagnostic(page, "notes"))).toEqual([
      "Codex: Reviewed ConsensFlow Computer Use engine (agent-desktop) is not installed on this host.",
      "Pi: Pi's own browser server still starts with it, and is not used.",
      "Pi: Native conflicts: mcp:cua-driver.",
      "Devin: Run the host in a session with a display.",
      "Grok Build: Native conflicts: mcp:my-cua.",
    ]);
    // What a row says for itself is not said twice.
    expect(diagnostic(page, "notes")?.textContent).not.toContain("cua-driver in Pi's mcp.json");
  });

  it("marks a harness whose running terminals must be relaunched, beside its name", async () => {
    const host = capabilitiesHost({ verified, settings: bothChosen });
    const page = await openCapabilities(host);
    expect(page.querySelector(".capability-relaunch")).toBeNull();
    await press(button(page, "Run checks"));
    const flagged = [...page.querySelectorAll<HTMLElement>(".capability-row[data-harness]")].filter((one) => one.querySelector(".capability-relaunch")).map((one) => one.dataset.harness);
    expect(flagged).toEqual(["claude", "codex"]);
    const mark = harnessOf(page, "claude")?.querySelector<HTMLElement>('[role="rowheader"] .capability-relaunch');
    expect(mark?.textContent).toBe("Relaunch needed");
    expect(mark?.title).toBe("Its running terminals keep the integration they started with. Relaunch them for the change to reach them.");
  });

  it("says why the checks did not run where the host refused, and keeps the table it had", async () => {
    const host = capabilitiesHost({ verified });
    const page = await openCapabilities(host);
    host.refuseNext("hostCapabilitiesVerify", "another run is still under way");
    await press(button(page, "Run checks"));
    expect(alertOf(page)).toBe("Checks did not run: another run is still under way");
    expect(statusOf(page)).toBe("");
    expect(diagnostic(page, "checks")?.textContent).toContain("Not run since host start.");
    expect(cellOf(page, "claude", "browserUse")?.dataset.state).toBe("enabled");
    expect(button(page, "Run checks")?.disabled).toBe(false);
  });

  it("draws no table for a host that names no harness, and still offers all three choices", async () => {
    const host = capabilitiesHost({ rows: () => [] });
    const page = await openCapabilities(host);
    expect(page.querySelector(".capability-table")).toBeNull();
    expect(page.querySelector(".capabilities > .dialog-note")?.textContent).toBe("The host reported no harnesses.");
    expect(page.querySelectorAll(".capability-choice")).toHaveLength(3);
    await press(button(page, "Run checks"));
    expect(statusOf(page)).toBe("Checks complete. Nothing needs attention.");
  });
});

describe("Settings → Capabilities: Native Harness Memory", () => {
  /** Delay the next answer to the UI while another window can still change this host. */
  function delayNextRead(link: Bridge) {
    const external = link.request.bind(link);
    let release!: () => void;
    const held = new Promise<void>((done) => {
      release = done;
    });
    const asked = vi.spyOn(link, "request").mockImplementationOnce(async (request) => {
      const answer = await external(request);
      await held;
      return answer;
    });
    return { external, release, asked };
  }

  it("defaults to Off in ConsensFlow in a separate card with the launch limits and file protections", async () => {
    const page = await openCapabilities(capabilitiesHost());
    const card = memoryCard(page)!;
    expect(card.querySelector("legend")?.textContent).toBe("Native Harness Memory");
    expect(card.closest(".capability-choices, .capability-table")).toBeNull();
    expect([...card.querySelectorAll("label")].map((label) => [label.textContent, label.querySelector("input")?.checked])).toEqual([
      ["Off in ConsensFlow", true],
      ["Native", false],
    ]);
    expect([...card.querySelectorAll("dt")].map((group) => [group.textContent, group.nextElementSibling?.textContent])).toEqual([
      ["Controlled per launch", "Claude Code, Codex, Muse Code, Grok Build and Antigravity (local launches when the CLI supports --disable-memory)."],
      ["No native harness memory", "Pi"],
      ["No local per-launch switch", "Devin CLI"],
    ]);
    expect(card.textContent).toContain("next terminal start");
    expect(card.textContent).toContain("--blind tasks always keep native memory off where supported");
    expect(card.textContent).toContain("never edits your CLAUDE.md, AGENTS.md or personal config files");
  });

  it("saves true and false alone, independently of the integration revision and verification", async () => {
    const host = capabilitiesHost({ settings: { computerUse: "consensflow", revision: 7 } });
    const page = await openCapabilities(host);
    await press(button(page, "Run checks"));
    const checks = diagnostic(page, "checks")?.textContent;
    for (const enabled of [true, false]) {
      const mode = enabled ? "native" : "off";
      await press(memoryOption(page, mode));
      expect(host.sent.at(-1)).toStrictEqual({ op: "hostCapabilitiesSet", native_memory_enabled: enabled });
      expect(memoryOption(page, mode)?.checked).toBe(true);
      expect(statusOf(page)).toBe(`Saved. Native Harness Memory on Local is now ${enabled ? "Native" : "Off in ConsensFlow"}.`);
      expect(host.settings()).toEqual({ browserUse: "native", computerUse: "consensflow", revision: 7 });
      expect(diagnostic(page, "checks")?.textContent).toBe(checks);
    }
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesVerify", "hostCapabilitiesSet", "hostCapabilitiesSet"]);
  });

  it("preserves focus, locks all choices while saving Off and restores Native when refused", async () => {
    const host = capabilitiesHost({ nativeMemoryEnabled: true });
    const page = await openCapabilities(host);
    const release = host.hold("hostCapabilitiesSet");
    host.refuseNext("hostCapabilitiesSet", "the ledger is read-only");
    const off = memoryOption(page, "off");
    off?.focus();
    await press(off);
    expect(off?.checked).toBe(true);
    expect(memoryCard(page)?.getAttribute("aria-busy")).toBe("true");
    expect(memoryCard(page)?.textContent).toContain("Saving…");
    expect([...page.querySelectorAll<HTMLInputElement>(".capability-option input")].every(locked)).toBe(true);
    await press(option(page, "computerUse", "consensflow"));
    expect(document.activeElement).toBe(off);
    release();
    await settle();
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet"]);
    expect(alertOf(page)).toBe("Not saved: the ledger is read-only");
    expect(memoryOption(page, "native")?.checked).toBe(true);
    expect(locked(off)).toBe(false);
  });

  it("refetches on a hostCapabilitiesChanged event even at the same mode revision", async () => {
    const link = fixtureLink({ ready: true });
    const sent = vi.spyOn(link, "request");
    const page = await mount(<AppSettingsDialog bridge={link} hostLabel="Local" initialSection="capabilities" onClose={() => undefined} />);
    const checks = diagnostic(page, "checks")?.textContent;
    expect(memoryOption(page, "off")?.checked).toBe(true);
    // A different window changes only memory. The event has no view of its own.
    await act(async () => {
      await link.request({ op: "hostCapabilitiesSet", native_memory_enabled: true });
    });
    expect(sent.mock.calls.map(([req]) => req.op)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet", "hostCapabilitiesGet"]);
    expect(memoryOption(page, "native")?.checked).toBe(true);
    expect(diagnostic(page, "host")?.textContent).toContain("settings revision 0");
    expect(diagnostic(page, "checks")?.textContent).toBe(checks);
    await press(memoryOption(page, "off"));
    expect(statusOf(page)).toContain("Off in ConsensFlow");
    await act(async () => {
      await link.request({ op: "hostCapabilitiesSet", native_memory_enabled: true });
    });
    expect(statusOf(page)).toBe("");
  });

  it("keeps the last known choice on a failed refresh and retries without writing", async () => {
    const link = fixtureLink();
    const external = link.request.bind(link);
    const page = await mount(<AppSettingsDialog bridge={link} hostLabel="Local" initialSection="capabilities" onClose={() => undefined} />);
    const asked = vi.spyOn(link, "request").mockRejectedValueOnce(new Error("host unavailable"));
    await act(async () => {
      await external({ op: "hostCapabilitiesSet", native_memory_enabled: true });
    });
    expect(alertOf(page)).toContain("host unavailable");
    expect(memoryOption(page, "off")?.checked).toBe(true);
    await press(button(page, "Try again"));
    expect(alertOf(page)).toBeNull();
    expect(memoryOption(page, "native")?.checked).toBe(true);
    expect(asked.mock.calls.map(([req]) => req.op)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesGet"]);
  });

  it("ignores an older read that arrives after a newer memory event on the same host", async () => {
    const link = fixtureLink();
    const page = await mount(<CapabilitiesSection bridge={link} hostLabel="Local" />);
    const { external, release, asked } = delayNextRead(link);
    await act(async () => {
      await external({ op: "hostCapabilitiesSet", native_memory_enabled: true });
      await external({ op: "hostCapabilitiesSet", native_memory_enabled: false });
    });
    expect(asked).toHaveBeenCalledTimes(2);
    release();
    await settle();
    expect(memoryOption(page, "off")?.checked).toBe(true);
  });

  it("reads once on mount and ignores a late answer from before the host reported missed events", async () => {
    const host = capabilitiesHost();
    const { external, release, asked } = delayNextRead(host.bridge);
    const section = (since: number) => (
      <StrictMode>
        <CapabilitiesSection bridge={host.bridge} hostLabel="Local" since={since} />
      </StrictMode>
    );
    const page = await mount(section(1));
    expect(asked.mock.calls).toEqual([[{ op: "hostCapabilitiesGet" }]]);
    // The first read captured Off. Only memory changes, with no event or revision bump.
    await external({ op: "hostCapabilitiesSet", native_memory_enabled: true });
    await show(section(2));
    expect(memoryOption(page, "native")?.checked).toBe(true);
    release();
    await settle();
    expect(memoryOption(page, "native")?.checked).toBe(true);
    expect(asked.mock.calls).toEqual([[{ op: "hostCapabilitiesGet" }], [{ op: "hostCapabilitiesGet" }]]);
  });

  it("keeps memory on its own machine and ignores a late answer from the previous host", async () => {
    const local = fixtureLink();
    const remote = fixtureLink({ nativeMemoryEnabled: true });
    const settings = (label: string, bridge: Bridge) => (
      <AppSettingsDialog key={label} hostLabel={label} isRemote={label !== "Local"} bridge={bridge} initialSection="capabilities" onClose={() => undefined} />
    );
    const page = await mount(settings("Local", local));
    expect(memoryOption(page, "off")?.checked).toBe(true);
    await show(settings("Build Mac", remote));
    expect(memoryOption(page, "native")?.checked).toBe(true);
    const { external, release, asked } = delayNextRead(remote);
    await external({ op: "hostCapabilitiesSet", computer_use: "consensflow" });
    expect(asked.mock.calls).toEqual([[{ op: "hostCapabilitiesGet" }]]);
    await show(settings("Local", local));
    expect(memoryOption(page, "off")?.checked).toBe(true);
    release();
    await settle();
    expect(memoryOption(page, "off")?.checked).toBe(true);
    await external({ op: "hostCapabilitiesSet", native_memory_enabled: false });
    await settle();
    expect(asked).toHaveBeenCalledTimes(1);
    await show(settings("Build Mac", remote));
    expect(memoryOption(page, "off")?.checked).toBe(true);
  });

  it("ignores an in-flight GET that resolves after a newer save, keeps Saved feedback, and avoids a redundant same-window GET", async () => {
    const link = fixtureLink({ ready: true });
    const siblingViews: Array<[string, number]> = [];
    const stopSibling = watchCapabilities(link, (answer) => {
      if (answer.ok) siblingViews.push([answer.view.settings.computerUse, answer.view.settings.revision]);
    });
    try {
      const page = await mount(<AppSettingsDialog bridge={link} hostLabel="Local" initialSection="capabilities" onClose={() => undefined} />);
      expect(option(page, "computerUse", "native")?.checked).toBe(true);
      expect(siblingViews).toEqual([["native", 0]]);

      // Start an in-flight GET via watchCapabilities (captures computerUse: "native", revision: 0).
      const { external, release, asked } = delayNextRead(link);
      await act(async () => {
        await external({ op: "hostCapabilitiesSet", native_memory_enabled: true });
      });
      expect(asked.mock.calls.map(([req]) => req.op)).toEqual(["hostCapabilitiesGet"]);

      // While that older GET is still in flight, save a newer choice in this window.
      await press(option(page, "computerUse", "consensflow"));
      expect(option(page, "computerUse", "consensflow")?.checked).toBe(true);
      expect(statusOf(page)).toBe("Saved. Computer Use on Local is now ConsensFlow.");
      expect(diagnostic(page, "host")?.textContent).toContain("settings revision 1");
      // Sibling watchers receive the fresher saved view without a redundant second GET.
      expect(siblingViews.at(-1)).toEqual(["consensflow", 1]);
      expect(asked.mock.calls.map(([req]) => req.op)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet"]);

      // Now the older in-flight GET resolves: it must NOT overwrite the newer saved view or erase "Saved.".
      release();
      await settle();
      expect(option(page, "computerUse", "consensflow")?.checked).toBe(true);
      expect(statusOf(page)).toBe("Saved. Computer Use on Local is now ConsensFlow.");
      expect(diagnostic(page, "host")?.textContent).toContain("settings revision 1");
      expect(siblingViews.at(-1)).toEqual(["consensflow", 1]);
      expect(asked.mock.calls.map(([req]) => req.op)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet"]);
    } finally {
      stopSibling();
    }
  });

  it("ignores an in-flight GET that resolves after a newer Run checks", async () => {
    const link = fixtureLink();
    const page = await mount(<AppSettingsDialog bridge={link} hostLabel="Local" initialSection="capabilities" onClose={() => undefined} />);
    expect(diagnostic(page, "checks")?.textContent).toContain("Not run since host start.");

    // Trigger an in-flight GET that captures the unverified view (verifiedAtMs undefined).
    const { external, release, asked } = delayNextRead(link);
    await act(async () => {
      await external({ op: "hostCapabilitiesSet", native_memory_enabled: true });
    });
    expect(asked.mock.calls.map(([req]) => req.op)).toEqual(["hostCapabilitiesGet"]);

    // Run checks finishes while the earlier GET is still in flight.
    await press(button(page, "Run checks"));
    expect(statusOf(page)).toMatch(/^Checks complete\./);
    expect(diagnostic(page, "checks")?.textContent).not.toContain("Not run since host start.");
    expect(diagnostic(page, "checks")?.querySelector("time")).not.toBeNull();
    const verifiedLines = linesOf(diagnostic(page, "checks"));

    // Releasing the stale GET must NOT overwrite the verified view or clear "Checks complete.".
    release();
    await settle();
    expect(statusOf(page)).toMatch(/^Checks complete\./);
    expect(linesOf(diagnostic(page, "checks"))).toEqual(verifiedLines);
    expect(memoryOption(page, "native")?.checked).toBe(true);
  });

  it("ignores an in-flight GET that resolves after a newer install", async () => {
    const host = capabilitiesHost({ runtime: { ...MISSING_RUNTIME, detail: HOST_NOT_INSTALLED }, settings: { browserUse: "consensflow" } });
    const page = await mount(<CapabilitiesSection bridge={host.bridge} hostLabel="Local" since={1} />);
    expect(chipOf(page, "browserUse")?.textContent).toBe("Not installed");

    // Start a slow watchCapabilities GET capturing missingRuntime via a since bump.
    const { release, asked } = delayNextRead(host.bridge);
    await show(<CapabilitiesSection bridge={host.bridge} hostLabel="Local" since={2} />);
    expect(asked.mock.calls.map(([req]) => req.op)).toEqual(["hostCapabilitiesGet"]);

    // Install completes while the earlier GET is still in flight.
    await press(button(page, "Install runtime"));
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(page.querySelector('.settings-foot [role="status"]')?.textContent).toBe("ConsensFlow browser runtime is ready on Local.");

    // Releasing the stale GET must NOT revert Ready to Not installed.
    release();
    await settle();
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(page.querySelector('.settings-foot [role="status"]')?.textContent).toBe("ConsensFlow browser runtime is ready on Local.");
  });

  it("still refreshes cleanly on external hostCapabilitiesChanged after a same-window save and when concurrent with a save", async () => {
    const link = fixtureLink({ ready: true });
    const external = link.request.bind(link);
    const asked = vi.spyOn(link, "request");
    const page = await mount(<AppSettingsDialog bridge={link} hostLabel="Local" initialSection="capabilities" onClose={() => undefined} />);
    asked.mockClear();

    // Same-window save suppresses its own duplicate GET.
    await press(option(page, "computerUse", "consensflow"));
    expect(option(page, "computerUse", "consensflow")?.checked).toBe(true);
    expect(statusOf(page)).toBe("Saved. Computer Use on Local is now ConsensFlow.");
    expect(asked.mock.calls.map(([req]) => req.op)).toEqual(["hostCapabilitiesSet"]);

    // An external window's change immediately afterwards still refreshes cleanly and clears "Saved.".
    await act(async () => {
      await external({ op: "hostCapabilitiesSet", computer_use: "native" });
    });
    expect(asked.mock.calls.map(([req]) => req.op)).toEqual(["hostCapabilitiesSet", "hostCapabilitiesGet"]);
    expect(option(page, "computerUse", "native")?.checked).toBe(true);
    expect(statusOf(page)).toBe("");

    // An external change arriving while our save is in flight and succeeds (2 events during 1 save) still refreshes.
    let releaseSave!: () => void;
    const heldSave = new Promise<void>((done) => {
      releaseSave = done;
    });
    asked.mockImplementationOnce(async (req) => {
      const answer = await external(req);
      await heldSave;
      return answer;
    });
    await press(option(page, "computerUse", "consensflow"));
    await act(async () => {
      await external({ op: "hostCapabilitiesSet", native_memory_enabled: true });
    });
    releaseSave();
    await settle();
    expect(option(page, "computerUse", "consensflow")?.checked).toBe(true);
    expect(memoryOption(page, "native")?.checked).toBe(true);

    // An external change arriving while our save is in flight and refused still refreshes cleanly.
    let releaseRefused!: () => void;
    const heldRefusal = new Promise<void>((done) => {
      releaseRefused = done;
    });
    asked.mockImplementationOnce(async () => {
      await heldRefusal;
      return { kind: "error", code: "refused", message: "the settings file is read-only" };
    });
    await press(option(page, "computerUse", "native"));
    await act(async () => {
      await external({ op: "hostCapabilitiesSet", native_memory_enabled: false });
    });
    releaseRefused();
    await settle();
    expect(alertOf(page)).toBe("Not saved: the settings file is read-only");
    expect(option(page, "computerUse", "consensflow")?.checked).toBe(true);
    expect(memoryOption(page, "off")?.checked).toBe(true);
  });
});

describe("Settings → Capabilities: a harness that keeps its two integrations together", () => {
  // Codex as the host plans it: where only one of its two would follow ConsensFlow, that one is kept Native too.
  const codex = (ready: Record<CapabilityKind, boolean>) => (now: HostCapabilitiesView["settings"]) => {
    const rows = KINDS.map((kind) =>
      now[kind] === "native"
        ? row("codex", kind)
        : ready[kind]
          ? row("codex", kind, { chosen: "consensflow", effectiveIntegration: "consensflow", reason: "launchConfigured" })
          : row("codex", kind, { chosen: "consensflow", state: "unavailable", reason: kind === "browserUse" ? "browserMissing" : "engineMissing" }),
    );
    const following = rows.filter((one) => one.effectiveIntegration === "consensflow");
    const held = following.length === 1 ? following[0] : undefined;
    const other = rows.find((one) => one !== held);
    if (held && other) {
      Object.assign(held, { effectiveIntegration: "native", state: "unavailable" }, ready[other.capability]
        ? { reason: "nativeCoupled", remediation: "Set both Browser Use and Computer Use to ConsensFlow, or both to Native, for Codex to follow." }
        : { reason: "nativeCoupledReplacementNotReady", remediation: "Codex bundles Browser Use and Computer Use together and stays Native until both ConsensFlow replacements are ready and selected." });
    }
    return [row("claude", "browserUse", { chosen: now.browserUse, effectiveIntegration: now.browserUse }), row("claude", "computerUse", { chosen: now.computerUse, effectiveIntegration: now.computerUse }), ...rows];
  };
  const BOTH_READY = { browserUse: true, computerUse: true };

  it("says nothing of it while the harness gets what was chosen", async () => {
    const page = await openCapabilities(capabilitiesHost({ rows: codex(BOTH_READY) }));
    expect(coupledOf(page)).toEqual([]);
    expect(button(page, "Switch both")).toBeUndefined();
    clear();
    const both = await openCapabilities(capabilitiesHost({ rows: codex(BOTH_READY), settings: { browserUse: "consensflow", computerUse: "consensflow" } }));
    expect(coupledOf(both)).toEqual([]);
    expect(saidIn(cellOf(both, "codex", "browserUse")).integration).toBe("ConsensFlow");
  });

  it("where one choice is all that stands in the way, says so once and offers Switch both, which saves both and has the harness follow", async () => {
    const host = capabilitiesHost({ rows: codex(BOTH_READY), settings: { browserUse: "consensflow" } });
    const said: string[] = [];
    const page = await openCapabilities(host, { onSaid: (words) => said.push(words) });
    const notices = coupledOf(page);
    expect(notices).toHaveLength(1);
    expect(notices[0]?.dataset.reason).toBe("nativeCoupled");
    expect(notices[0]?.querySelector("span")?.textContent).toBe("Codex bundles Browser Use and Computer Use together and stays Native until both are set to ConsensFlow.");
    // The row names it and leaves the telling to the notice: the host's sentence is not repeated in it.
    expect(saidIn(cellOf(page, "codex", "browserUse"))).toEqual({ integration: "Native", problem: "Kept with its Computer Use", fix: null });
    expect(saidIn(cellOf(page, "codex", "computerUse"))).toEqual({ integration: "Native", problem: null, fix: null });
    expect(panel(page)?.textContent).not.toContain("or both to Native");
    expect(buttonsOf(page)).toEqual(["Open CF4 browser", "Switch both", "Run checks"]);
    expect(button(page, "Switch both")?.className).toBe("quiet-button");

    const letGo = host.hold("hostCapabilitiesSet");
    await press(button(page, "Switch both"));
    // Both are named, whichever was already ConsensFlow: the host is left nothing to guess.
    expect(host.sent.at(-1)).toEqual({ op: "hostCapabilitiesSet", browser_use: "consensflow", computer_use: "consensflow" });
    expect(button(page, "Switch both")?.disabled).toBe(true);
    expect(page.querySelector('.capability-choice[data-capability="computerUse"]')?.getAttribute("aria-busy")).toBe("true");
    expect(option(page, "computerUse", "consensflow")?.checked).toBe(true);
    letGo();
    await settle();

    expect(host.settings()).toEqual({ browserUse: "consensflow", computerUse: "consensflow", revision: 1 });
    expect(coupledOf(page)).toEqual([]);
    expect(saidIn(cellOf(page, "codex", "browserUse"))).toEqual({ integration: "ConsensFlow", problem: null, fix: null });
    expect(saidIn(cellOf(page, "codex", "computerUse")).integration).toBe("ConsensFlow");
    // What changed is what is said.
    expect(statusOf(page)).toBe("Saved. Computer Use on Local is now ConsensFlow.");
    expect(said).toEqual(["Computer Use on Local is now ConsensFlow."]);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet"]);
  });

  it("offers Switch both from either side, and installs the browser runtime with it where that is needed", async () => {
    const host = capabilitiesHost({ rows: codex(BOTH_READY), settings: { computerUse: "consensflow" }, runtime: MISSING_RUNTIME });
    const page = await openCapabilities(host);
    expect(saidIn(cellOf(page, "codex", "computerUse")).problem).toBe("Kept with its Browser Use");
    await press(button(page, "Switch both"));
    expect(host.sent.slice(1)).toEqual([{ op: "hostCapabilitiesSet", browser_use: "consensflow", computer_use: "consensflow" }, { op: "hostBrowserProvision" }]);
    expect(statusOf(page)).toBe("ConsensFlow browser runtime is ready on Local.");
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
  });

  it("where a replacement is not ready, says what the bundle waits for and offers no button that would not put it right", async () => {
    const host = capabilitiesHost({ rows: codex({ browserUse: true, computerUse: false }), settings: { browserUse: "consensflow", computerUse: "consensflow" } });
    const page = await openCapabilities(host);
    const notices = coupledOf(page);
    expect(notices).toHaveLength(1);
    expect(notices[0]?.dataset.reason).toBe("nativeCoupledReplacementNotReady");
    expect(notices[0]?.textContent).toBe("Codex bundles Browser Use and Computer Use together and stays Native until both ConsensFlow replacements are ready and selected.");
    expect(notices[0]?.querySelector("button")).toBeNull();
    expect(button(page, "Switch both")).toBeUndefined();
    expect(buttonsOf(page)).toEqual(["Open CF4 browser", "Run checks"]);
    // The row that waits is named for what it is kept with; the one that failed keeps its own reason.
    expect(saidIn(cellOf(page, "codex", "browserUse"))).toEqual({ integration: "Native", problem: "Kept with its Computer Use", fix: null });
    expect(saidIn(cellOf(page, "codex", "computerUse"))).toEqual({ integration: "Native", problem: "Engine not installed", fix: null });
    // Said once: the host's sentence for the row is the notice.
    expect(panel(page)?.textContent?.match(/bundles Browser Use and Computer Use together/g)).toHaveLength(1);
  });

  it("names every harness it holds for, in one sentence", async () => {
    const held = (harness: string) => [
      row(harness, "browserUse", { chosen: "consensflow", state: "unavailable", reason: "nativeCoupled" }),
      row(harness, "computerUse"),
    ];
    const page = await openCapabilities(capabilitiesHost({ rows: () => [...held("codex"), ...held("pi")], settings: { browserUse: "consensflow" } }));
    expect(coupledOf(page)).toHaveLength(1);
    expect(coupledOf(page)[0]?.querySelector("span")?.textContent).toBe("Codex and Pi bundle Browser Use and Computer Use together and stay Native until both are set to ConsensFlow.");
    expect(page.querySelectorAll(".capability-coupled button")).toHaveLength(1);
  });
});

describe("Settings → Capabilities: ConsensFlow's browser runtime", () => {
  it("says nothing of a runtime for a host that tells of none", async () => {
    const host = capabilitiesHost({ settings: { browserUse: "consensflow" } });
    const page = await openCapabilities(host);
    expect(chipOf(page, "browserUse")).toBeNull();
    expect(page.querySelector(".persistent-browser")).toBeNull();
    expect(diagnostic(page, "browser")).toBeNull();
    await press(option(page, "browserUse", "native"));
    await press(option(page, "browserUse", "consensflow"));
    // Nothing to install is known of: nothing is asked for.
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet", "hostCapabilitiesSet"]);
  });

  it("says Ready in a word where it is, with nothing to install", async () => {
    const page = await openCapabilities(capabilitiesHost({ runtime: READY_RUNTIME, settings: { browserUse: "consensflow" } }));
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(chipOf(page, "browserUse")?.dataset.tone).toBe("ok");
    expect(hostSaid(page, "browserUse")).toBeNull();
    expect(button(page, "Repair runtime")).toBeUndefined();
    expect(buttonsOf(page)).toEqual(["Open CF4 browser", "Run checks"]);
  });

  it("keeps Ready quiet with no Repair button when canAutoProvision is false, even if detail is present", async () => {
    const page = await openCapabilities(
      capabilitiesHost({
        runtime: { ...READY_RUNTIME, canAutoProvision: false, detail: "Browser runtime is up to date." },
        settings: { browserUse: "consensflow" },
      }),
    );
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(chipOf(page, "browserUse")?.dataset.tone).toBe("ok");
    expect(hostSaid(page, "browserUse")).toBeNull();
    expect(fixesOf(page, "browserUse")).toEqual([]);
    expect(button(page, "Repair runtime")).toBeUndefined();
    expect(buttonsOf(page)).toEqual(["Open CF4 browser", "Run checks"]);
  });

  it("shows detail and manualPrerequisite on a Ready runtime when npm is missing for Lighthouse, with no Repair button or auto-install", async () => {
    const missingLighthouseNoNpm = "Page checks with Lighthouse are not installed. npm was not found on this host.";
    const needsNpm = "Install npm on this host (it usually comes with Node.js) so ConsensFlow can install Lighthouse.";
    const host = capabilitiesHost({
      runtime: { ...READY_RUNTIME, canAutoProvision: false, manualPrerequisite: needsNpm, detail: missingLighthouseNoNpm },
      settings: { browserUse: "consensflow" },
    });
    const page = await openCapabilities(host);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet"]);
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(chipOf(page, "browserUse")?.dataset.tone).toBe("ok");
    expect(hostSaid(page, "browserUse")).toBe(missingLighthouseNoNpm);
    expect(fixesOf(page, "browserUse")).toEqual([needsNpm]);
    expect(button(page, "Repair runtime")).toBeUndefined();
    expect(buttonsOf(page)).toEqual(["Open CF4 browser", "Run checks"]);

    // Switching from Native to ConsensFlow saves cleanly without attempting auto-provision.
    clear();
    const fresh = capabilitiesHost({
      runtime: { ...READY_RUNTIME, canAutoProvision: false, manualPrerequisite: needsNpm, detail: missingLighthouseNoNpm },
    });
    const picked = await openCapabilities(fresh);
    await press(option(picked, "browserUse", "consensflow"));
    expect(opsOf(fresh)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet"]);
    expect(statusOf(picked)).toBe("Saved. Browser Use on Local is now ConsensFlow.");
    expect(chipOf(picked, "browserUse")?.textContent).toBe("Ready");
    expect(hostSaid(picked, "browserUse")).toBe(missingLighthouseNoNpm);
    expect(fixesOf(picked, "browserUse")).toEqual([needsNpm]);
    expect(button(picked, "Repair runtime")).toBeUndefined();

    // Empty detail alongside manualPrerequisite renders no blank detail paragraph.
    clear();
    const emptyDetail = await openCapabilities(
      capabilitiesHost({
        runtime: { ...READY_RUNTIME, canAutoProvision: false, manualPrerequisite: needsNpm, detail: "" },
        settings: { browserUse: "consensflow" },
      }),
    );
    expect(hostSaid(emptyDetail, "browserUse")).toBeNull();
    expect(fixesOf(emptyDetail, "browserUse")).toEqual([needsNpm]);
  });

  it("shows detail and Repair runtime on a Ready runtime with canAutoProvision true, and sends hostBrowserProvision on click", async () => {
    const missingLighthouse = "Page checks with Lighthouse are not installed. Repair runtime adds them.";
    const host = capabilitiesHost({
      runtime: { ...READY_RUNTIME, canAutoProvision: true, detail: missingLighthouse },
      settings: { browserUse: "consensflow" },
    });
    const page = await openCapabilities(host);
    // Opening Settings only reads capabilities; it does not auto-provision.
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet"]);
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(chipOf(page, "browserUse")?.dataset.tone).toBe("ok");
    expect(hostSaid(page, "browserUse")).toBe(missingLighthouse);
    expect(buttonsOf(page)).toEqual(["Repair runtime", "Open CF4 browser", "Run checks"]);
    expect(button(page, "Repair runtime")?.className).toBe("quiet-button");

    const letGo = host.hold("hostBrowserProvision");
    await press(button(page, "Repair runtime"));
    expect(host.sent.at(-1)).toEqual({ op: "hostBrowserProvision" });
    expect(statusOf(page)).toBe(INSTALLING);
    expect(chipOf(page, "browserUse")?.textContent).toBe("Installing");
    expect(hostSaid(page, "browserUse")).toBeNull();
    expect(button(page, "Repair runtime")).toBeUndefined();
    letGo();
    await settle();

    expect(statusOf(page)).toBe("ConsensFlow browser runtime is ready on Local.");
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(chipOf(page, "browserUse")?.dataset.tone).toBe("ok");
    expect(hostSaid(page, "browserUse")).toBeNull();
    expect(button(page, "Repair runtime")).toBeUndefined();
    expect(buttonsOf(page)).toEqual(["Open CF4 browser", "Run checks"]);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostBrowserProvision"]);
  });

  it("keeps Ready with failure-retry detail and Repair runtime when Lighthouse install fails, without announcing Ready success", async () => {
    const missingLighthouse = "Page checks with Lighthouse are not installed. Repair runtime adds them.";
    const retryHint = "Lighthouse could not be installed: network error. The browser works. Repair runtime tries again.";
    const needsNpm = "Install npm on this host (it usually comes with Node.js) so ConsensFlow can install Lighthouse.";
    const missingNpmDetail = "The browser works. Page checks with Lighthouse are not installed.";
    let nextProvision: "retryHint" | "missingNpm" | "refuse" | "clean" = "retryHint";
    const host = capabilitiesHost({
      runtime: { ...READY_RUNTIME, canAutoProvision: true, detail: missingLighthouse },
      settings: { browserUse: "consensflow" },
    });
    const bridge: Bridge = {
      onEvent: host.bridge.onEvent,
      request: async (req) => {
        if (req.op === "hostBrowserProvision" && nextProvision === "refuse") {
          host.refuseNext("hostBrowserProvision", "npm exited with code 1");
          host.become({ ...READY_RUNTIME, canAutoProvision: true, detail: retryHint });
        }
        const answer = await host.bridge.request(req);
        if (req.op === "hostBrowserProvision" && answer.kind === "hostCapabilities") {
          if (nextProvision === "retryHint") {
            return { ...answer, view: { ...answer.view, browserRuntime: { ...READY_RUNTIME, canAutoProvision: true, detail: retryHint } } };
          }
          if (nextProvision === "missingNpm") {
            return {
              ...answer,
              view: { ...answer.view, browserRuntime: { ...READY_RUNTIME, canAutoProvision: false, manualPrerequisite: needsNpm, detail: missingNpmDetail } },
            };
          }
        }
        return answer;
      },
    };
    const said: string[] = [];
    const page = await mount(<CapabilitiesSection bridge={bridge} hostLabel="Local" onSaid={(words) => said.push(words)} />);
    const footerStatus = () => page.querySelector('.settings-foot [role="status"]')?.textContent ?? null;
    const footerAlert = () => page.querySelector('[role="alert"]')?.textContent ?? null;

    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(chipOf(page, "browserUse")?.dataset.tone).toBe("ok");
    expect(hostSaid(page, "browserUse")).toBe(missingLighthouse);
    expect(button(page, "Repair runtime")?.disabled).toBe(false);

    // 1. Repair returns state: "ready" with Lighthouse failure detail -> alert failure, never announce Ready success.
    await press(button(page, "Repair runtime"));
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostBrowserProvision"]);
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(chipOf(page, "browserUse")?.dataset.tone).toBe("ok");
    expect(hostSaid(page, "browserUse")).toBe(retryHint);
    expect(button(page, "Repair runtime")?.disabled).toBe(false);
    expect(footerAlert()).toBe(retryHint);
    expect(footerStatus()).toBe("");
    expect(said).toEqual([]);

    // 2. Repair fails (!answer.ok) and recovery GET still reports ready + retry detail -> alert answer.why, never announce Ready success.
    nextProvision = "refuse";
    await press(button(page, "Repair runtime"));
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(hostSaid(page, "browserUse")).toBe(retryHint);
    expect(footerAlert()).toBe("Could not repair browser runtime: npm exited with code 1");
    expect(footerStatus()).toBe("");
    expect(said).toEqual([]);

    // 3. Repair returns clean ready (no detail, no manualPrerequisite, canAutoProvision: false) -> announces Ready success.
    nextProvision = "clean";
    await press(button(page, "Repair runtime"));
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(hostSaid(page, "browserUse")).toBeNull();
    expect(button(page, "Repair runtime")).toBeUndefined();
    expect(footerAlert()).toBeNull();
    expect(footerStatus()).toBe("ConsensFlow browser runtime is ready on Local.");
    expect(said).toEqual(["ConsensFlow browser runtime is ready on Local."]);

    // 4. Repair returns state: "ready" with manualPrerequisite + detail (npm missing) -> alert failure, never announce Ready success.
    clear();
    nextProvision = "missingNpm";
    const noNpmSaid: string[] = [];
    const noNpmHost = capabilitiesHost({
      runtime: { ...READY_RUNTIME, canAutoProvision: true, detail: missingLighthouse },
      settings: { browserUse: "consensflow" },
    });
    const noNpmBridge: Bridge = {
      onEvent: noNpmHost.bridge.onEvent,
      request: async (req) => {
        const answer = await noNpmHost.bridge.request(req);
        return req.op === "hostBrowserProvision" && answer.kind === "hostCapabilities"
          ? {
              ...answer,
              view: { ...answer.view, browserRuntime: { ...READY_RUNTIME, canAutoProvision: false, manualPrerequisite: needsNpm, detail: missingNpmDetail } },
            }
          : answer;
      },
    };
    const noNpmPage = await mount(<CapabilitiesSection bridge={noNpmBridge} hostLabel="Local" onSaid={(words) => noNpmSaid.push(words)} />);
    await press(button(noNpmPage, "Repair runtime"));
    expect(chipOf(noNpmPage, "browserUse")?.textContent).toBe("Ready");
    expect(hostSaid(noNpmPage, "browserUse")).toBe(missingNpmDetail);
    expect(fixesOf(noNpmPage, "browserUse")).toEqual([needsNpm]);
    expect(button(noNpmPage, "Repair runtime")).toBeUndefined();
    expect(noNpmPage.querySelector('[role="alert"]')?.textContent).toBe(missingNpmDetail);
    expect(noNpmPage.querySelector('.settings-foot [role="status"]')?.textContent).toBe("");
    expect(noNpmSaid).toEqual([]);
  });

  it("has the host install the runtime the moment ConsensFlow is picked for Browser Use, says so while it runs, and shows it ready", async () => {
    const host = capabilitiesHost({ runtime: { ...MISSING_RUNTIME, detail: HOST_NOT_INSTALLED } });
    const said: string[] = [];
    const page = await openCapabilities(host, { onSaid: (words) => said.push(words) });
    // Left to the harnesses: nothing of ConsensFlow's runtime is shown, and nothing is to be pressed for it.
    expect(readiness(page, "browserUse")).toBeNull();
    expect(buttonsOf(page)).toEqual(["Run checks"]);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet"]);

    const letGo = host.hold("hostBrowserProvision");
    await press(option(page, "browserUse", "consensflow"));
    // Saved first, then installed: asked of the host at once, with nothing more to press.
    expect(host.sent.slice(1)).toEqual([{ op: "hostCapabilitiesSet", browser_use: "consensflow" }, { op: "hostBrowserProvision" }]);
    expect(option(page, "browserUse", "consensflow")?.checked).toBe(true);
    const status = panel(page)?.querySelector<HTMLElement>('.settings-foot [role="status"]');
    expect(status?.textContent).toBe(INSTALLING);
    // Under way, not done: never in the colour of a success.
    expect(status?.dataset.tone).toBe("pending");
    expect(chipOf(page, "browserUse")?.textContent).toBe("Installing");
    expect(chipOf(page, "browserUse")?.dataset.state).toBe("provisioning");
    expect(chipOf(page, "browserUse")?.dataset.tone).toBe("busy");
    expect(readiness(page, "browserUse")?.querySelector(".capability-progress")?.getAttribute("aria-hidden")).toBe("true");
    // The host's "run setup" is this window's to do: it is not said beside the window doing it.
    expect(panel(page)?.textContent).not.toContain("Run setup");
    // One thing at a time: nothing is there to press for a second install, and nothing else is asked of the host meanwhile.
    expect([...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => [one.textContent, one.disabled])).toEqual([["Open CF4 browser", false], ["Run checks", true]]);
    expect([...page.querySelectorAll<HTMLInputElement>(".capability-option input")].every(locked)).toBe(true);
    await press(option(page, "computerUse", "consensflow"));
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet", "hostBrowserProvision"]);

    letGo();
    await settle();
    expect(statusOf(page)).toBe("ConsensFlow browser runtime is ready on Local.");
    expect(status?.dataset.tone).toBeUndefined();
    expect(alertOf(page)).toBeNull();
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(chipOf(page, "browserUse")?.dataset.tone).toBe("ok");
    expect(readiness(page, "browserUse")?.querySelector(".capability-progress")).toBeNull();
    expect(diagnostic(page, "browser")?.textContent).toContain("Disposable sessions, which Run checks tests: passed.");
    expect([...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => [one.textContent, one.disabled])).toEqual([["Open CF4 browser", false], ["Run checks", false]]);
    expect(said).toEqual(["Browser Use on Local is now ConsensFlow.", "ConsensFlow browser runtime is ready on Local."]);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet", "hostBrowserProvision"]);
  });

  it("installs nothing where the runtime is ready, and nothing for a pick that is not ConsensFlow for Browser Use", async () => {
    const ready = capabilitiesHost({ runtime: READY_RUNTIME });
    const page = await openCapabilities(ready);
    await press(option(page, "browserUse", "consensflow"));
    expect(statusOf(page)).toBe("Saved. Browser Use on Local is now ConsensFlow.");
    expect(opsOf(ready)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet"]);
    expect(buttonsOf(page)).toEqual(["Open CF4 browser", "Run checks"]);

    clear();
    // Computer Use needs no browser runtime, and neither does Native.
    const missing = capabilitiesHost({ runtime: MISSING_RUNTIME, settings: { browserUse: "consensflow" } });
    const other = await openCapabilities(missing);
    await press(option(other, "computerUse", "consensflow"));
    await press(option(other, "browserUse", "native"));
    expect(opsOf(missing)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet", "hostCapabilitiesSet"]);
    // Native now: nothing stands in the way, so nothing is said of it or offered to press.
    expect(readiness(other, "browserUse")).toBeNull();
    expect(button(other, "Install runtime")).toBeUndefined();
  });

  it.each<[BrowserRuntimeState, string, string]>([
    ["missingRuntime", "Install runtime", "Not installed"],
    ["missingBrowser", "Install runtime", "Browser not installed"],
    ["revisionMismatch", "Repair runtime", "Out of date"],
    ["failed", "Repair runtime", "Install failed"],
  ])("offers, where ConsensFlow is already chosen and the runtime is %s, one button (%s) that has the host put it right", async (state, act, label) => {
    const host = capabilitiesHost({ runtime: { ...MISSING_RUNTIME, state, detail: state === "failed" ? "npm exited with code 1" : HOST_NOT_INSTALLED }, settings: { browserUse: "consensflow" } });
    const page = await openCapabilities(host);
    // Read, and no more: an install is not started by looking at Settings.
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet"]);
    expect(chipOf(page, "browserUse")?.textContent).toBe(label);
    // Why an install failed is the host's to say. What to do about the rest is the button's: no "run setup" beside it.
    expect(hostSaid(page, "browserUse")).toBe(state === "failed" ? "npm exited with code 1" : null);
    // It stands in the way of what was chosen: said in the colour of that.
    expect(chipOf(page, "browserUse")?.dataset.tone).toBe(state === "failed" ? "danger" : "warn");
    expect(buttonsOf(page)).toEqual([act, "Open CF4 browser", "Run checks"]);
    expect(button(page, act)?.className).toBe("quiet-button");

    const letGo = host.hold("hostBrowserProvision");
    await press(button(page, act));
    expect(host.sent.at(-1)).toEqual({ op: "hostBrowserProvision" });
    expect(statusOf(page)).toBe(INSTALLING);
    expect(chipOf(page, "browserUse")?.textContent).toBe("Installing");
    expect(button(page, act)).toBeUndefined();
    letGo();
    await settle();
    expect(statusOf(page)).toBe("ConsensFlow browser runtime is ready on Local.");
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(buttonsOf(page)).toEqual(["Open CF4 browser", "Run checks"]);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostBrowserProvision"]);
  });

  it.each<[BrowserRuntimeState, string]>([
    ["missingNode", "Needs Node.js"],
    ["missingNpm", "Needs npm"],
  ])("says plainly what is to be installed by hand where the runtime is %s, and starts no install", async (state, label) => {
    const host = capabilitiesHost({ runtime: { ...MISSING_RUNTIME, state, canAutoProvision: false, manualPrerequisite: NEEDS_NODE, detail: HOST_NO_NODE } });
    const page = await openCapabilities(host, { hostLabel: "Linux Box", isRemote: true });
    await press(option(page, "browserUse", "consensflow"));
    // The choice is saved, and nothing is installed: there is something to do on the host first.
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet"]);
    expect(statusOf(page)).toBe("Saved. Browser Use on Linux Box is now ConsensFlow.");
    expect(chipOf(page, "browserUse")?.textContent).toBe(label);
    expect(chipOf(page, "browserUse")?.dataset.tone).toBe("warn");
    // Why, as the host found it (a Node.js that is there and too old is not called missing), and what to do, in its words.
    expect(hostSaid(page, "browserUse")).toBe(HOST_NO_NODE);
    expect(fixesOf(page, "browserUse")).toEqual([NEEDS_NODE]);
    expect(buttonsOf(page)).toEqual(["Open CF4 browser", "Run checks"]);
    // What to do is said in words, not as a command to paste into a terminal.
    expect(panel(page)?.textContent).not.toMatch(/npm (--prefix|install)|playwright-core/);
  });

  it("starts no install while something is to be installed by hand first, whatever else the host says", async () => {
    const host = capabilitiesHost({ runtime: { ...MISSING_RUNTIME, manualPrerequisite: NEEDS_NODE } });
    const page = await openCapabilities(host);
    await press(option(page, "browserUse", "consensflow"));
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet"]);
    expect(button(page, "Install runtime")).toBeUndefined();
    expect(fixesOf(page, "browserUse")).toEqual([NEEDS_NODE]);
  });

  it("offers no install where the host cannot install the runtime by itself, and says why in the host's words", async () => {
    const host = capabilitiesHost({ runtime: { ...MISSING_RUNTIME, canAutoProvision: false, detail: "This host is reached through a local proxy." } });
    const page = await openCapabilities(host);
    await press(option(page, "browserUse", "consensflow"));
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet"]);
    expect(buttonsOf(page)).toEqual(["Open CF4 browser", "Run checks"]);
    expect(chipOf(page, "browserUse")?.textContent).toBe("Not installed");
    expect(hostSaid(page, "browserUse")).toBe("This host is reached through a local proxy.");
  });

  it("says why an install failed, and reads the host again for what it now holds", async () => {
    const host = capabilitiesHost({ runtime: MISSING_RUNTIME });
    const said: string[] = [];
    const page = await openCapabilities(host, { onSaid: (words) => said.push(words) });
    const letGo = host.hold("hostBrowserProvision");
    await press(option(page, "browserUse", "consensflow"));
    expect(statusOf(page)).toBe(INSTALLING);
    // The install fails on the host, which keeps what it came to.
    host.refuseNext("hostBrowserProvision", "npm exited with code 1");
    host.become({ state: "failed", detail: "getaddrinfo ENOTFOUND registry.npmjs.org" });
    letGo();
    await settle();

    expect(alertOf(page)).toBe("Not installed: npm exited with code 1");
    expect(statusOf(page)).toBe("");
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet", "hostBrowserProvision", "hostCapabilitiesGet"]);
    // The choice was saved and stays; the runtime is shown as the host now tells it, with what can be done.
    expect(option(page, "browserUse", "consensflow")?.checked).toBe(true);
    expect(chipOf(page, "browserUse")?.textContent).toBe("Install failed");
    expect(chipOf(page, "browserUse")?.dataset.tone).toBe("danger");
    expect(hostSaid(page, "browserUse")).toBe("getaddrinfo ENOTFOUND registry.npmjs.org");
    expect(button(page, "Run checks")?.disabled).toBe(false);
    expect(said).toEqual(["Browser Use on Local is now ConsensFlow."]);

    // Pressed, Repair asks again, and what was said of the failure is over.
    await press(button(page, "Repair runtime"));
    expect(alertOf(page)).toBeNull();
    expect(statusOf(page)).toBe("ConsensFlow browser runtime is ready on Local.");
    expect(opsOf(host).slice(-1)).toEqual(["hostBrowserProvision"]);
  });

  it("does not call an install failed that the host goes on with, or has ended, after this window's request for it was lost", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const host = capabilitiesHost({ runtime: MISSING_RUNTIME, settings: { browserUse: "consensflow" } });
    const said: string[] = [];
    const page = await openCapabilities(host, { onSaid: (words) => said.push(words) });
    // The connection goes while the host installs, and comes back to a host still at it.
    const letGo = host.hold("hostBrowserProvision");
    await press(button(page, "Install runtime"));
    host.refuseNext("hostBrowserProvision", "host connection closed");
    host.become({ state: "provisioning", canAutoProvision: false, detail: HOST_INSTALLING });
    letGo();
    await settle();
    expect(alertOf(page)).toBeNull();
    expect(statusOf(page)).toBe(INSTALLING);
    expect(hostSaid(page, "browserUse")).toBe(HOST_INSTALLING);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostBrowserProvision", "hostCapabilitiesGet"]);

    // Read again until it has ended: ready, with no failure left said.
    host.become({ ...READY_RUNTIME, disposableVerified: true });
    await act(async () => void vi.advanceTimersByTime(3000));
    await settle();
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(alertOf(page)).toBeNull();
    expect(opsOf(host)).not.toContain("hostCapabilitiesSet");

    // Lost, and ended meanwhile: it is ready, and said so.
    clear();
    const done = capabilitiesHost({ runtime: MISSING_RUNTIME, settings: { browserUse: "consensflow" } });
    const other = await openCapabilities(done, { onSaid: (words) => said.push(words) });
    const release = done.hold("hostBrowserProvision");
    await press(button(other, "Install runtime"));
    done.refuseNext("hostBrowserProvision", "host connection closed");
    done.become({ ...READY_RUNTIME, disposableVerified: true });
    release();
    await settle();
    expect(alertOf(other)).toBeNull();
    expect(statusOf(other)).toBe("ConsensFlow browser runtime is ready on Local.");
    expect(said).toEqual(["ConsensFlow browser runtime is ready on Local."]);
  });

  it("says an install failed when the host cannot be reached for it at all, and still reads it again", async () => {
    const host = capabilitiesHost({ runtime: MISSING_RUNTIME, settings: { browserUse: "consensflow" } });
    const asked: string[] = [];
    const bridge: Bridge = {
      onEvent: host.bridge.onEvent,
      request: (req) => {
        asked.push(req.op);
        return req.op === "hostBrowserProvision" ? Promise.reject(new Error("host connection closed")) : host.bridge.request(req);
      },
    };
    const page = await mount(<CapabilitiesSection bridge={bridge} hostLabel="Local" />);
    await press(button(page, "Install runtime"));
    expect(page.querySelector('[role="alert"]')?.textContent).toBe("Not installed: host connection closed");
    expect(asked).toEqual(["hostCapabilitiesGet", "hostBrowserProvision", "hostCapabilitiesGet"]);
    expect(button(page, "Install runtime")?.disabled).toBe(false);
  });

  it("does not call a runtime installed that the host answers is still not ready", async () => {
    const host = capabilitiesHost({ runtime: MISSING_RUNTIME, settings: { browserUse: "consensflow" } });
    const bridge: Bridge = {
      onEvent: host.bridge.onEvent,
      request: async (req) => {
        const answer = await host.bridge.request(req);
        return req.op === "hostBrowserProvision" && answer.kind === "hostCapabilities"
          ? { ...answer, view: { ...answer.view, browserRuntime: { ...MISSING_RUNTIME, state: "failed", detail: "The self-test could not launch the browser." } } }
          : answer;
      },
    };
    const said: string[] = [];
    const page = await mount(<CapabilitiesSection bridge={bridge} hostLabel="Local" onSaid={(words) => said.push(words)} />);
    await press(button(page, "Install runtime"));
    expect(page.querySelector('[role="alert"]')?.textContent).toBe("Not installed: the browser runtime on Local is not ready.");
    expect(chipOf(page, "browserUse")?.textContent).toBe("Install failed");
    expect(hostSaid(page, "browserUse")).toBe("The self-test could not launch the browser.");
    expect(button(page, "Repair runtime")?.disabled).toBe(false);
    expect(said).toEqual([]);
  });

  it("shows an install the host already runs as under way, asks for no second one, and reads the host again until it has ended", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const host = capabilitiesHost({ runtime: { ...MISSING_RUNTIME, state: "provisioning", canAutoProvision: false, detail: HOST_INSTALLING }, settings: { browserUse: "consensflow" } });
    const page = await openCapabilities(host);
    const status = panel(page)?.querySelector<HTMLElement>('.settings-foot [role="status"]');
    expect(status?.textContent).toBe(INSTALLING);
    expect(status?.dataset.tone).toBe("pending");
    expect(chipOf(page, "browserUse")?.textContent).toBe("Installing");
    expect(hostSaid(page, "browserUse")).toBe(HOST_INSTALLING);
    expect(readiness(page, "browserUse")?.querySelector(".capability-progress")).not.toBeNull();
    // Nothing to press for it, and no checks to run against a half-installed runtime.
    expect([...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => [one.textContent, one.disabled])).toEqual([["Open CF4 browser", false], ["Run checks", true]]);
    // The choices are the host's to take all the same, and picking ConsensFlow again asks for no install.
    await press(option(page, "browserUse", "native"));
    await press(option(page, "browserUse", "consensflow"));
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet", "hostCapabilitiesSet"]);

    // Still installing when read again.
    await act(async () => void vi.advanceTimersByTime(3000));
    await settle();
    expect(opsOf(host).slice(3)).toEqual(["hostCapabilitiesGet"]);
    expect(status?.textContent).toBe(INSTALLING);

    host.become({ ...READY_RUNTIME, disposableVerified: true });
    await act(async () => void vi.advanceTimersByTime(3000));
    await settle();
    expect(opsOf(host).slice(3)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesGet"]);
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(status?.textContent).not.toBe(INSTALLING);
    expect(button(page, "Run checks")?.disabled).toBe(false);

    // Ended: the host is not read again for it.
    await act(async () => void vi.advanceTimersByTime(30_000));
    await settle();
    expect(opsOf(host).slice(3)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesGet"]);
    expect(opsOf(host)).not.toContain("hostBrowserProvision");
  });

  it("hides stale pre-install detail at t=0 and polls every 1s for live step progress without overlapping polls", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const host = capabilitiesHost({ runtime: { ...MISSING_RUNTIME, detail: HOST_NOT_INSTALLED } });
    const page = await openCapabilities(host);
    const letGoProvision = host.hold("hostBrowserProvision");

    // Picking ConsensFlow starts install: t=0 hides stale missingRuntime detail while showing Installing.
    await press(option(page, "browserUse", "consensflow"));
    expect(chipOf(page, "browserUse")?.textContent).toBe("Installing");
    expect(chipOf(page, "browserUse")?.dataset.state).toBe("provisioning");
    expect(hostSaid(page, "browserUse")).toBeNull();
    expect(statusOf(page)).toBe(INSTALLING);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet", "hostBrowserProvision"]);

    // Step 1 arrives on the first 1s active poll while footer role="status" stays stable.
    const step1 = "Step 1 of 3: Installing browser runtime (playwright-core 1.66.0)…";
    host.become({ state: "provisioning", canAutoProvision: false, detail: step1 });
    await act(async () => void vi.advanceTimersByTime(1000));
    await settle();
    expect(hostSaid(page, "browserUse")).toBe(step1);
    expect(statusOf(page)).toBe(INSTALLING);
    expect(host.sent.filter((req) => req.op === "hostCapabilitiesGet")).toHaveLength(2);

    // Step 2 updates live on the next 1s poll.
    const step2 = "Step 2 of 3: Downloading Chrome for Testing (40%)…";
    host.become({ state: "provisioning", canAutoProvision: false, detail: step2 });
    await act(async () => void vi.advanceTimersByTime(1000));
    await settle();
    expect(hostSaid(page, "browserUse")).toBe(step2);
    expect(statusOf(page)).toBe(INSTALLING);
    expect(host.sent.filter((req) => req.op === "hostCapabilitiesGet")).toHaveLength(3);

    // Single-flight guard: a slow Step 3 poll blocks overlapping concurrent polls across multiple 1s ticks.
    const step3 = "Step 3 of 3: Running browser self-test…";
    host.become({ state: "provisioning", canAutoProvision: false, detail: step3 });
    const letGoPoll = host.hold("hostCapabilitiesGet");
    await act(async () => void vi.advanceTimersByTime(1000));
    expect(host.sent.filter((req) => req.op === "hostCapabilitiesGet")).toHaveLength(4);
    await act(async () => void vi.advanceTimersByTime(3000));
    expect(host.sent.filter((req) => req.op === "hostCapabilitiesGet")).toHaveLength(4);
    letGoPoll();
    await settle();
    expect(hostSaid(page, "browserUse")).toBe(step3);
    expect(statusOf(page)).toBe(INSTALLING);

    // A non-provisioning poll response before hostBrowserProvision resolves does not prematurely settle the view.
    host.become({ ...READY_RUNTIME, disposableVerified: true });
    await act(async () => void vi.advanceTimersByTime(1000));
    await settle();
    expect(chipOf(page, "browserUse")?.textContent).toBe("Installing");
    expect(hostSaid(page, "browserUse")).toBe(step3);

    // Once hostBrowserProvision settles, UI becomes Ready and polling stops.
    letGoProvision();
    await settle();
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(hostSaid(page, "browserUse")).toBeNull();
    expect(readiness(page, "browserUse")?.querySelector(".capability-progress")).toBeNull();
    expect(statusOf(page)).toBe("ConsensFlow browser runtime is ready on Local.");
    expect(button(page, "Run checks")?.disabled).toBe(false);

    const getsAtFinish = host.sent.filter((req) => req.op === "hostCapabilitiesGet").length;
    await act(async () => void vi.advanceTimersByTime(10_000));
    await settle();
    expect(host.sent.filter((req) => req.op === "hostCapabilitiesGet")).toHaveLength(getsAtFinish);
  });

  it("ignores a late in-flight provisioning poll after hostBrowserProvision settles ready or failed", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });

    // Case 1: late in-flight "provisioning" poll resolves after hostBrowserProvision settles "ready"
    // (including a same-tick race resolved immediately after hostBrowserProvision before React cleanup).
    const step1 = "Step 1 of 3: Installing browser runtime (playwright-core 1.66.0)…";
    const step3 = "Step 3 of 3: Running browser self-test…";
    for (const sameTick of [false, true]) {
      const host = capabilitiesHost({ runtime: { ...MISSING_RUNTIME, detail: HOST_NOT_INSTALLED }, settings: { browserUse: "consensflow" } });
      const views: Array<BrowserRuntimeState | undefined> = [];
      let getCount = 0;
      let releaseLatePoll: (() => void) | null = null;
      let provisionResolve: ((res: HostResponse) => void) | null = null;
      const bridge: Bridge = {
        onEvent: host.bridge.onEvent,
        request: async (req) => {
          if (req.op === "hostBrowserProvision") {
            const settled = await host.bridge.request(req);
            return new Promise<HostResponse>((resolve) => {
              provisionResolve = () => resolve(settled);
            });
          }
          if (req.op === "hostCapabilitiesGet") {
            getCount += 1;
            const res = await host.bridge.request(req);
            if (getCount === 3) {
              // Capture the in-flight "provisioning" payload before provision settles, and deliver it late.
              expect(res.kind === "hostCapabilities" && res.view.browserRuntime?.state).toBe("provisioning");
              return new Promise<HostResponse>((resolve) => {
                releaseLatePoll = () => resolve(res);
              });
            }
            return res;
          }
          return host.bridge.request(req);
        },
      };

      const page = await mount(<CapabilitiesSection bridge={bridge} hostLabel="Local" onCapabilitiesView={(v) => views.push(v.browserRuntime?.state)} />);
      await press(button(page, "Install runtime"));
      expect(hostSaid(page, "browserUse")).toBeNull();

      host.become({ state: "provisioning", canAutoProvision: false, detail: step1 });
      await act(async () => void vi.advanceTimersByTime(1000));
      await settle();
      expect(hostSaid(page, "browserUse")).toBe(step1);

      host.become({ state: "provisioning", canAutoProvision: false, detail: step3 });
      await act(async () => void vi.advanceTimersByTime(1000));
      expect(releaseLatePoll).not.toBeNull();

      const resolveProvision = provisionResolve as (() => void) | null;
      const resolveLatePoll = releaseLatePoll as (() => void) | null;
      expect(resolveProvision).not.toBeNull();
      expect(resolveLatePoll).not.toBeNull();

      if (sameTick) {
        // Resolve provision first, then let the late poll land in the very next microtask before React effect cleanup.
        await act(async () => {
          resolveProvision?.();
          await Promise.resolve();
          resolveLatePoll?.();
        });
        await settle();
      } else {
        await act(async () => {
          resolveProvision?.();
        });
        await settle();
        expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
        await act(async () => {
          resolveLatePoll?.();
        });
        await settle();
      }

      expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
      expect(hostSaid(page, "browserUse")).toBeNull();
      expect(readiness(page, "browserUse")?.querySelector(".capability-progress")).toBeNull();
      expect(page.querySelector('.settings-foot [role="status"]')?.textContent).toBe("ConsensFlow browser runtime is ready on Local.");
      expect(button(page, "Run checks")?.disabled).toBe(false);
      expect(views.at(-1)).toBe("ready");
      clear();
    }

    // Case 2: late in-flight "provisioning" poll resolves after hostBrowserProvision fails and recovery settles "failed".
    const failedHost = capabilitiesHost({ runtime: { ...MISSING_RUNTIME, detail: HOST_NOT_INSTALLED }, settings: { browserUse: "consensflow" } });
    let failedGetCount = 0;
    let releaseLateFailedPoll: (() => void) | null = null;
    const letGoFailedProvision = failedHost.hold("hostBrowserProvision");
    const failedBridge: Bridge = {
      onEvent: failedHost.bridge.onEvent,
      request: async (req) => {
        if (req.op === "hostCapabilitiesGet") {
          failedGetCount += 1;
          const res = await failedHost.bridge.request(req);
          if (failedGetCount === 2) {
            // Capture the in-flight "provisioning" response from t=1s and hold it past failure + recovery.
            expect(res.kind === "hostCapabilities" && res.view.browserRuntime?.state).toBe("provisioning");
            return new Promise<HostResponse>((resolve) => {
              releaseLateFailedPoll = () => resolve(res);
            });
          }
          return res;
        }
        return failedHost.bridge.request(req);
      },
    };
    const failedPage = await mount(<CapabilitiesSection bridge={failedBridge} hostLabel="Local" />);
    await press(button(failedPage, "Install runtime"));
    expect(hostSaid(failedPage, "browserUse")).toBeNull();

    failedHost.become({ state: "provisioning", canAutoProvision: false, detail: "Step 2 of 3: Downloading Chrome for Testing (40%)…" });
    await act(async () => void vi.advanceTimersByTime(1000));
    expect(releaseLateFailedPoll).not.toBeNull();

    // Provision fails and host records "failed"; recovery hostCapabilitiesGet (failedGetCount === 3) reads "failed".
    failedHost.refuseNext("hostBrowserProvision", "npm exited with code 1");
    failedHost.become({ state: "failed", canAutoProvision: true, detail: "getaddrinfo ENOTFOUND registry.npmjs.org" });
    letGoFailedProvision();
    await settle();
    expect(chipOf(failedPage, "browserUse")?.textContent).toBe("Install failed");
    expect(hostSaid(failedPage, "browserUse")).toBe("getaddrinfo ENOTFOUND registry.npmjs.org");
    expect(failedPage.querySelector('[role="alert"]')?.textContent).toBe("Not installed: npm exited with code 1");
    expect(button(failedPage, "Repair runtime")?.disabled).toBe(false);

    // Now the late in-flight "provisioning" poll resolves: it must be ignored and never revert the failed state.
    const resolveLateFailed = releaseLateFailedPoll as (() => void) | null;
    await act(async () => {
      resolveLateFailed?.();
    });
    await settle();
    expect(chipOf(failedPage, "browserUse")?.textContent).toBe("Install failed");
    expect(hostSaid(failedPage, "browserUse")).toBe("getaddrinfo ENOTFOUND registry.npmjs.org");
    expect(failedPage.querySelector('[role="alert"]')?.textContent).toBe("Not installed: npm exited with code 1");
    expect(readiness(failedPage, "browserUse")?.querySelector(".capability-progress")).toBeNull();
    expect(button(failedPage, "Repair runtime")?.disabled).toBe(false);
  });

  it("does not hold Settings open for an install: the choice is saved once the host has answered it", async () => {
    const host = capabilitiesHost({ runtime: MISSING_RUNTIME });
    let closed = 0;
    const page = await openCapabilities(host, { onClose: () => (closed += 1) });
    host.hold("hostBrowserProvision");
    await press(option(page, "browserUse", "consensflow"));
    expect(statusOf(page)).toBe(INSTALLING);
    await press(button(page, "Close"));
    expect(page.querySelector(".settings-leave")).toBeNull();
    expect(closed).toBe(1);
    expect(host.settings().browserUse).toBe("consensflow");
  });
});

describe("Settings → Capabilities: the way to the host's CF4 browser", () => {
  const chosen = { runtime: READY_RUNTIME, settings: { browserUse: "consensflow" } } as const;
  const open = (page: ParentNode) => button(panel(page) as HTMLElement, "Open CF4 browser");

  it("is offered beside the runtime's state while Browser Use is ConsensFlow, and not while it is Native", async () => {
    const host = capabilitiesHost(chosen);
    const page = await openCapabilities(host);
    expect(buttonsOf(page)).toEqual(["Open CF4 browser", "Run checks"]);
    // Discreet: a link in the line of the state, not a button beside Run checks.
    expect(open(page)?.className).toBe("link-button");
    expect(open(page)?.closest(".capability-readiness")?.getAttribute("data-capability")).toBe("browserUse");

    await press(option(page, "browserUse", "native"));
    expect(open(page)).toBeUndefined();
    expect(buttonsOf(page)).toEqual(["Run checks"]);
    await press(option(page, "browserUse", "consensflow"));
    expect(open(page)).toBeDefined();
  });

  it("is not offered on a host that cannot keep a signed-in browser", async () => {
    const headless = await openCapabilities(capabilitiesHost({ ...chosen, facts: { authBrowserSupported: false } }));
    expect(open(headless)).toBeUndefined();
    expect(diagnostic(headless, "host")?.textContent).toContain("Signed-in browsing in a CF4 browser is not supported on this host.");
  });

  it("is offered on a host that tells of no runtime too", async () => {
    const { runtime: _, ...bare } = chosen;
    const page = await openCapabilities(capabilitiesHost(bare));
    expect(readiness(page, "browserUse")?.querySelector(".capability-chip")).toBeNull();
    expect(open(page)).toBeDefined();
  });

  it("opens this host's CF4 browser over Settings, asks the host nothing it was already told, and gives the keyboard back when it closes", async () => {
    const host = capabilitiesHost({ ...chosen, facts: { isHeadless: true } });
    const said: string[] = [];
    const page = await openCapabilities(host, { onSaid: (words) => said.push(words) });
    expect(page.querySelector(".browser-dialog")).toBeNull();
    expect(host.others).not.toContain("browserAuthStatus");

    await press(open(page));
    const browser = page.querySelector<HTMLElement>(".browser-dialog");
    expect(browser?.querySelector("h2")?.textContent).toBe("CF4 browser");
    // Read for its state, and opened by nobody: looking is not signing in.
    expect(host.others.filter((op) => op.startsWith("browser"))).toEqual(["browserAuthStatus"]);
    // Manual profile maintenance controls remain intact inside Settings -> Capabilities -> Open CF4 browser.
    expect(button(browser as HTMLElement, "Open browser")).toBeDefined();
    expect(button(browser as HTMLElement, "Clear saved profile")).toBeDefined();
    // Whether the host has a screen was read with the capabilities: it is said here, and not asked again.
    expect(browser?.querySelector(".browser-host")?.textContent).toBe("Host: Local (no screen)");
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet"]);
    // Settings stays under it, as it was.
    expect(tab(page)?.getAttribute("aria-selected")).toBe("true");
    expect(option(page, "browserUse", "consensflow")?.checked).toBe(true);

    await press(button(browser as HTMLElement, "Close"));
    expect(page.querySelector(".browser-dialog")).toBeNull();
    expect(panel(page)?.hidden).toBe(false);
    expect(document.activeElement).toBe(open(page));
  });
});

describe("Settings → Capabilities: Details", () => {
  it("is closed until it is asked for, and holds everything that is not needed to choose", async () => {
    const page = await openCapabilities(capabilitiesHost({ runtime: READY_RUNTIME, computer: MAC_READY }));
    expect(details(page)?.open).toBe(false);
    expect(details(page)?.querySelector("summary")?.textContent).toBe("Details");
    expect([...(details(page)?.querySelectorAll("dt") ?? [])].map((one) => one.textContent)).toEqual(["Host", "Browser runtime", "Desktop control", "Checks"]);
    // Nothing to set or press in it.
    expect(details(page)?.querySelectorAll("button, input, select, a")).toHaveLength(0);
    await act(async () => {
      details(page)?.querySelector("summary")?.click();
    });
    expect(details(page)?.open).toBe(true);
  });

  it("says what the host is: its platform, whether it has a desktop, its settings revision, and whether it can keep a signed-in browser", async () => {
    const page = await openCapabilities(capabilitiesHost());
    expect(linesOf(diagnostic(page, "host"))).toEqual(["macos/aarch64 · desktop session · settings revision 0"]);
    clear();
    const headless = await openCapabilities(capabilitiesHost({ facts: { hostPlatform: "linux/x86_64", isHeadless: true, authBrowserSupported: false } }));
    expect(linesOf(diagnostic(headless, "host"))).toEqual(["linux/x86_64 · headless, no desktop session · settings revision 0", "Signed-in browsing in a CF4 browser is not supported on this host."]);
  });

  it("keeps apart the disposable sessions Run checks tests and the browser signed-in sessions run in, which it does not", async () => {
    const host = capabilitiesHost({ runtime: READY_RUNTIME, settings: { browserUse: "consensflow" } });
    const page = await openCapabilities(host);
    const browser = diagnostic(page, "browser");
    expect(linesOf(browser).slice(0, 2)).toEqual(["Ready · Playwright 1.66.0 · Chromium 1259", "Disposable sessions, which Run checks tests: not passed."]);
    // The vendor's own browser, by name, in ConsensFlow's profile and never the owner's.
    const vendor = "Signed-in sessions use Google Chrome, a vendor-signed browser. It runs in ConsensFlow's isolated profile, never your personal profiles.";
    expect(signedIn(page)?.dataset.kind).toBe("vendorSigned");
    expect(signedIn(page)?.dataset.tone).toBeUndefined();
    expect(signedIn(page)?.textContent).toBe(vendor);

    // A run of checks brings the disposable line up to date, and leaves the signed-in one as it was.
    await press(button(page, "Run checks"));
    expect(linesOf(diagnostic(page, "browser"))[1]).toBe("Disposable sessions, which Run checks tests: passed.");
    expect(signedIn(page)?.textContent).toBe(vendor);
    // Details has no engine or browser to pick.
    expect(panel(page)?.querySelectorAll("select, textarea")).toHaveLength(0);
    expect(panel(page)?.querySelectorAll("input")).toHaveLength(6);
    expect(buttonsOf(page)).toEqual(["Open CF4 browser", "Run checks"]);
  });

  it("is where the runtime is told of while Browser Use is Native, and nowhere else", async () => {
    const page = await openCapabilities(capabilitiesHost({ runtime: MISSING_RUNTIME }));
    expect(readiness(page, "browserUse")).toBeNull();
    expect(linesOf(diagnostic(page, "browser"))[0]).toBe("Not installed · Playwright 1.66.0 · Chromium 1259");
  });

  it("says of the vendor's browser what the host says of it, once: the profile is ConsensFlow's own", async () => {
    const host = capabilitiesHost({ runtime: { ...READY_RUNTIME, persistentBrowserNotice: VENDOR_NOTICE } });
    const page = await openCapabilities(host);
    expect(signedIn(page)?.dataset.tone).toBeUndefined();
    expect(signedIn(page)?.textContent).toBe(`Signed-in sessions use Google Chrome, a vendor-signed browser. ${VENDOR_NOTICE}`);
    expect(diagnostic(page, "browser")?.textContent?.match(/personal/g)).toHaveLength(1);
  });

  it("warns where the host has no browser for signed-in sessions, and says in the host's words what to do about it", async () => {
    const none = capabilitiesHost({ runtime: { ...UNNAMED_RUNTIME, persistentBrowserKind: "unavailable" } });
    const page = await openCapabilities(none);
    expect(signedIn(page)?.dataset.kind).toBe("unavailable");
    expect(signedIn(page)?.dataset.tone).toBe("warn");
    expect(signedIn(page)?.textContent).toBe("No browser for signed-in sessions on Local.");
    // Said, not announced as a failure: nothing went wrong, and the footer's alert stays for what does.
    expect(alertOf(page)).toBeNull();
    expect(signedIn(page)?.getAttribute("role")).toBeNull();
    // The automation runtime is ready all the same: the two are told apart.
    expect(linesOf(diagnostic(page, "browser"))[0]).toMatch(/^Ready · /);
    // A warning by its mark as well as its colour, and none of the vendor's mark.
    const mark = (at: ParentNode | null | undefined) => [...(at?.querySelectorAll("svg path") ?? [])].map((one) => one.getAttribute("d")).join(" ");
    const warning = mark(signedIn(page));
    expect(warning).not.toBe("");

    clear();
    const vendor = await openCapabilities(capabilitiesHost({ runtime: READY_RUNTIME }));
    expect(mark(signedIn(vendor))).not.toBe("");
    expect(mark(signedIn(vendor))).not.toBe(warning);

    for (const why of [
      "Install Google Chrome on this host to use signed-in pages.",
      "Update Google Chrome on this host to version 144 or newer.",
      "The saved profile belongs to Microsoft Edge. Clear it to use Google Chrome.",
    ]) {
      clear();
      const told = await openCapabilities(capabilitiesHost({ runtime: { ...UNNAMED_RUNTIME, persistentBrowserKind: "unavailable", persistentBrowserNotice: why } }));
      expect(signedIn(told)?.textContent).toBe(`No browser for signed-in sessions on Local. ${why}`);
    }
  });

  it("says what is installed where that is not what the runtime is pinned to", async () => {
    const host = capabilitiesHost({
      runtime: { ...MISSING_RUNTIME, state: "revisionMismatch", installedPlaywrightVersion: "1.64.0", installedChromiumRevision: "1240" },
      settings: { browserUse: "consensflow" },
    });
    const page = await openCapabilities(host);
    expect(linesOf(diagnostic(page, "browser"))[0]).toBe("Out of date · Playwright 1.66.0 (1.64.0 installed) · Chromium 1259 (1240 installed)");
  });

  it("says what a probe found of the desktop: the session, the engine, what it can do, and the two macOS permissions kept apart", async () => {
    const page = await openCapabilities(capabilitiesHost({ computer: MAC_READY }));
    const desktop = diagnostic(page, "desktop");
    expect(linesOf(desktop)).toEqual([
      "Interactive macOS (Aqua) · cf-desktop 1.4.1",
      "Semantic control supported · Input supported · Screen images not supported · Evidence: probe-only",
      // Screen Recording is optional: not granted is said, and is never a warning.
      "Accessibility granted · Screen Recording not granted (optional) · granted to ConsensFlow.app",
    ]);
    expect(desktop?.querySelector("code")?.textContent).toBe("ConsensFlow.app");

    clear();
    const denied = await openCapabilities(capabilitiesHost({ computer: { ...MAC_DENIED, screenRecordingGranted: true, imageSupported: true } }));
    expect(linesOf(diagnostic(denied, "desktop")).slice(1)).toEqual([
      "Semantic control not supported · Input not supported · Screen images supported · Evidence: probe-only",
      "Accessibility not granted · Screen Recording granted · granted to ConsensFlow.app",
    ]);
  });

  it("tells of no permissions where the host has none to tell of, and of no engine where it names none", async () => {
    const page = await openCapabilities(capabilitiesHost({ computer: SESSION_0 }));
    expect(linesOf(diagnostic(page, "desktop"))[0]).toBe("Windows Session 0 (no desktop) · cf-desktop 1.4.1");
    expect(diagnostic(page, "desktop")?.querySelector('[data-diagnostic="permissions"]')).toBeNull();
    clear();
    const bare = await openCapabilities(capabilitiesHost({ computer: NO_ENGINE }));
    expect(linesOf(diagnostic(bare, "desktop"))[0]).toBe("Interactive macOS (Aqua) · no engine");
    clear();
    expect(diagnostic(await openCapabilities(capabilitiesHost()), "desktop")).toBeNull();
  });

  it.each([
    ["macos-aqua", "Interactive macOS (Aqua)"],
    ["macos-headless", "Headless macOS (no GUI session)"],
    ["windows-interactive", "Interactive Windows session"],
    ["windows-session-0", "Windows Session 0 (no desktop)"],
    ["linux-x11", "Interactive Linux (X11)"],
    ["linux-wayland", "Interactive Linux (Wayland)"],
    ["linux-headless", "Headless Linux (no display)"],
    // What the host writes for an OS it does not know is shown as it wrote it.
    ["freebsd-unknown", "freebsd-unknown"],
  ])("says the session %s in plain words", async (sessionClass, words) => {
    const page = await openCapabilities(capabilitiesHost({ computer: { ...MAC_READY, sessionClass } }));
    expect(linesOf(diagnostic(page, "desktop"))[0]).toBe(`${words} · cf-desktop 1.4.1`);
  });
});

describe("Settings → Capabilities: ConsensFlow's desktop control", () => {
  const chosen = { settings: { computerUse: "consensflow" } } as const;
  /** What is said under Computer Use: the state in a word, the host's reason, and what to do. */
  const desktopSays = (page: ParentNode) => ({ state: chipOf(page, "computerUse")?.textContent ?? null, tone: chipOf(page, "computerUse")?.dataset.tone ?? null, said: hostSaid(page, "computerUse"), fixes: fixesOf(page, "computerUse") });

  it("shows optional Screen Recording hint until granted, and says nothing once both are granted or host tells of none", async () => {
    const readyNoScreen = await openCapabilities(capabilitiesHost({ ...chosen, runtime: READY_RUNTIME, computer: MAC_READY }));
    // Screen Recording is optional: semantic control is ready (ok tone, never warn), with optional screenshot setup.
    expect(desktopSays(readyNoScreen)).toEqual({
      state: "Ready · screenshots optional",
      tone: "ok",
      said: null,
      fixes: [
        "Screen Recording is optional (semantic control works without it). Turn on ConsensFlow.app in System Settings > Privacy & Security > Screen & System Audio Recording to enable window screenshots, then click Run checks.",
      ],
    });
    expect(panel(readyNoScreen)?.querySelector(".capabilities")?.textContent).not.toMatch(/Screen Recording not granted(?! \(optional\))/);
    clear();
    const fullyReady = await openCapabilities(
      capabilitiesHost({ ...chosen, runtime: READY_RUNTIME, computer: { ...MAC_READY, screenRecordingGranted: true, imageSupported: true } }),
    );
    expect(readiness(fullyReady, "computerUse")).toBeNull();
    clear();
    const bare = await openCapabilities(capabilitiesHost({ ...chosen, runtime: READY_RUNTIME }));
    expect(readiness(bare, "computerUse")).toBeNull();
  });

  it("offers Open Screen Recording only locally when macOS Screen Recording is optional", async () => {
    let opened = 0;
    const localHost = capabilitiesHost({ ...chosen, runtime: READY_RUNTIME, computer: MAC_READY });
    const localPage = await mount(
      <CapabilitiesSection
        bridge={localHost.bridge}
        hostLabel="Local"
        isRemote={false}
        onOpenScreenRecordingSettings={async () => {
          opened += 1;
        }}
      />,
    );
    const btn = button(localPage, "Open Screen Recording");
    expect(btn).not.toBeUndefined();
    await press(btn);
    expect(opened).toBe(1);

    clear();
    const remoteHost = capabilitiesHost({ ...chosen, runtime: READY_RUNTIME, computer: MAC_READY });
    const remotePage = await mount(
      <CapabilitiesSection
        bridge={remoteHost.bridge}
        hostLabel="Build Mac"
        isRemote
        onOpenScreenRecordingSettings={async () => {
          opened += 1;
        }}
      />,
    );
    expect(button(remotePage, "Open Screen Recording")).toBeUndefined();
  });

  it("says what is missing only while Computer Use is ConsensFlow: on Native nothing stands in the way", async () => {
    const host = capabilitiesHost({ computer: MAC_DENIED });
    const page = await openCapabilities(host);
    expect(readiness(page, "computerUse")).toBeNull();
    await press(option(page, "computerUse", "consensflow"));
    expect(desktopSays(page).state).toBe("Accessibility not granted");
    await press(option(page, "computerUse", "native"));
    expect(readiness(page, "computerUse")).toBeNull();
  });

  it("where Accessibility is not granted: says so, with the host's reason and what to do", async () => {
    const host = capabilitiesHost({ ...chosen, computer: MAC_DENIED });
    const page = await openCapabilities(host, { hostLabel: "Build Mac", isRemote: true });
    expect(desktopSays(page)).toEqual({
      state: "Accessibility not granted",
      tone: "warn",
      said: "Accessibility is not granted to ConsensFlow.app.",
      fixes: ["Open System Settings → Privacy & Security → Accessibility and switch on ConsensFlow.app."],
    });
    // Never offer a local System Settings button when inspecting a remote host.
    expect(button(page, "Open Privacy & Security")).toBeUndefined();
  });

  it("adapts macOS 27.3+ Protection Override and 27.0–27.2 Device Control labels and opens Privacy & Security only locally", async () => {
    const protectionOverrideDenied = {
      ...MAC_DENIED,
      reason: "macOS System & App Protection Override permission is not granted for ConsensFlow 4.",
      remediation:
        "Open System Settings > Privacy & Security > System & App Protection Override, click + to add and allow ConsensFlow 4 (not Accessibility, which macOS 27.3+ reserves for assistive tools), then click Run checks.",
    };
    let opened = 0;
    const localHost = capabilitiesHost({ ...chosen, computer: protectionOverrideDenied });
    const localPage = await mount(
      <CapabilitiesSection
        bridge={localHost.bridge}
        hostLabel="Local"
        isRemote={false}
        onOpenDesktopPermissionSettings={async () => {
          opened += 1;
        }}
      />,
    );
    expect(desktopSays(localPage).state).toBe("Protection Override not granted");
    expect(linesOf(diagnostic(localPage, "desktop"))[2]).toContain("System & App Protection Override not granted");
    const openBtn = button(localPage, "Open Privacy & Security");
    expect(openBtn).not.toBeNull();
    await press(openBtn);
    expect(opened).toBe(1);

    clear();
    const deviceControlDenied = {
      ...MAC_DENIED,
      reason: "macOS Device Control and Data Access permission is not granted for ConsensFlow 4.",
      remediation: "Open System Settings > Privacy & Security > Device Control and Data Access, add and allow ConsensFlow 4, then click Run checks.",
    };
    const remoteHost = capabilitiesHost({ ...chosen, computer: deviceControlDenied });
    const remotePage = await mount(
      <CapabilitiesSection
        bridge={remoteHost.bridge}
        hostLabel="Build Mac"
        isRemote
        onOpenDesktopPermissionSettings={async () => {
          opened += 1;
        }}
      />,
    );
    expect(desktopSays(remotePage).state).toBe("Device Control not granted");
    expect(linesOf(diagnostic(remotePage, "desktop"))[2]).toContain("Device Control and Data Access not granted");
    expect(button(remotePage, "Open Privacy & Security")).toBeUndefined();
  });

  it("is honest about Windows Session 0: no desktop, and what to do about it", async () => {
    const host = capabilitiesHost({ ...chosen, facts: { hostPlatform: "windows/x86_64", isHeadless: true }, computer: SESSION_0 });
    const page = await openCapabilities(host, { hostLabel: "Windows Box", isRemote: true });
    expect(desktopSays(page)).toEqual({
      state: "No desktop to control",
      tone: "warn",
      said: "The host runs in Session 0, which has no interactive desktop.",
      fixes: ["Run the ConsensFlow host in your signed-in session (User mode) instead of at boot."],
    });
  });

  it("never passes over a session with no desktop, whatever else the host says of its engine", async () => {
    const host = capabilitiesHost({ ...chosen, computer: { ...MAC_READY, sessionClass: "macos-headless" } });
    const page = await openCapabilities(host);
    expect(desktopSays(page).state).toBe("No desktop to control");
  });

  it("never passes over an Accessibility that is not granted, whatever the engine says it supports", async () => {
    const host = capabilitiesHost({ ...chosen, computer: { ...MAC_READY, accessibilityGranted: false } });
    const page = await openCapabilities(host);
    expect(desktopSays(page).state).toBe("Accessibility not granted");
    // Off macOS there is no such permission to have: its absence stands in no one's way.
    clear();
    const { accessibilityGranted: _a, screenRecordingGranted: _s, responsibleApp: _r, ...plain } = MAC_READY;
    const windows = await openCapabilities(capabilitiesHost({ ...chosen, computer: { ...plain, sessionClass: "windows-interactive" } }));
    expect(readiness(windows, "computerUse")).toBeNull();
  });

  it("says not installed of a host with no engine, in the host's words, and unavailable of one that is there and cannot be used", async () => {
    const host = capabilitiesHost({ ...chosen, computer: NO_ENGINE });
    const page = await openCapabilities(host);
    expect(desktopSays(page)).toEqual({
      state: "Desktop engine not installed",
      tone: "warn",
      said: "ConsensFlow Computer Use engine adapter is not installed in this build yet.",
      fixes: ["Use Native Computer Use or wait for the Computer Use adapter."],
    });
    clear();
    const broken = await openCapabilities(capabilitiesHost({ ...chosen, computer: { ...NO_ENGINE, engineName: "cf-desktop" } }));
    expect(desktopSays(broken).state).toBe("Desktop engine unavailable");
    clear();
    // An engine that answers and can do nothing is no engine that works.
    const idle = await openCapabilities(capabilitiesHost({ ...chosen, computer: { ...MAC_READY, semanticSupported: false, inputSupported: false } }));
    expect(desktopSays(idle).state).toBe("Desktop engine unavailable");
  });

  it("says when a relaunch is needed, and of which app", async () => {
    const host = capabilitiesHost({ ...chosen, computer: { ...MAC_READY, relaunchRequired: true } });
    const page = await openCapabilities(host);
    // Nothing else is wrong: only the relaunch is said.
    expect(desktopSays(page)).toEqual({ state: null, tone: null, said: null, fixes: ["Relaunch needed. Quit and reopen ConsensFlow.app on this host for the change to take effect."] });
    clear();
    const { responsibleApp: _, ...unnamed } = MAC_READY;
    const other = await openCapabilities(capabilitiesHost({ ...chosen, computer: { ...unnamed, relaunchRequired: true } }));
    expect(fixesOf(other, "computerUse")).toEqual(["Relaunch needed. Quit and reopen ConsensFlow on this host for the change to take effect."]);
  });

  it("offers no engine to pick and nothing to press in desktop readiness", async () => {
    const host = capabilitiesHost({ ...chosen, runtime: READY_RUNTIME, computer: MAC_DENIED });
    const page = await openCapabilities(host);
    expect([...page.querySelectorAll(".capability-choices .capability-choice legend")].map((one) => one.textContent)).toEqual(["Browser Use", "Computer Use"]);
    for (const choice of page.querySelectorAll(".capability-choices .capability-choice")) {
      expect([...choice.querySelectorAll(".capability-option")].map((one) => one.textContent)).toEqual(["Native", "ConsensFlow"]);
    }
    expect(panel(page)?.querySelectorAll("select, textarea")).toHaveLength(0);
    expect(panel(page)?.querySelectorAll("input")).toHaveLength(6);
    expect(panel(page)?.querySelectorAll('input:not([type="radio"])')).toHaveLength(0);
    expect(buttonsOf(page)).toEqual(["Run checks"]);
    // Read-only: it shows what a probe found, and asks the OS for nothing.
    expect(readiness(page, "computerUse")?.querySelectorAll("button, input, select, a")).toHaveLength(0);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet"]);
  });

  it("is brought up to date by Run checks: what was missing and is there now is said no more", async () => {
    let granted = false;
    const host = capabilitiesHost({ ...chosen, computer: MAC_DENIED });
    const request = host.bridge.request;
    // The person grants Accessibility in System Settings; the next probe finds it.
    host.bridge.request = async (req) => {
      const answer = await request(req);
      return granted && answer.kind === "hostCapabilities" ? { ...answer, view: { ...answer.view, computerRuntime: MAC_READY } } : answer;
    };
    const page = await openCapabilities(host);
    expect(desktopSays(page).state).toBe("Accessibility not granted");
    granted = true;
    await press(button(page, "Run checks"));
    expect(desktopSays(page)).toMatchObject({ state: "Ready · screenshots optional", tone: "ok" });
    expect(linesOf(diagnostic(page, "desktop"))[2]).toContain("Accessibility granted");
  });
});

describe("the preview's made-up host", () => {
  const viewOf = async (link: ReturnType<typeof fixtureLink>, request: HostRequest) => {
    const answer = await link.request(request);
    if (answer.kind !== "hostCapabilities") throw new Error(`answered ${answer.kind}`);
    return answer.view;
  };
  /** The made-up host as the page at `?preview=<name>` starts it. */
  const preview = (name: string) => {
    window.history.replaceState(null, "", `?preview=${name}`);
    try {
      return fixtureLink();
    } finally {
      window.history.replaceState(null, "", window.location.pathname);
    }
  };
  /** What each harness gets, as `harness:capability` → the integration and why. */
  const got = (view: HostCapabilitiesView) => Object.fromEntries(view.rows.map((one) => [`${one.harness}:${one.capability}`, `${one.effectiveIntegration} ${one.reason}`]));

  it("keeps the choices it is given, installs its browser runtime when asked, and names the browser signed-in sessions run in", async () => {
    vi.useFakeTimers();
    const link = fixtureLink();
    expect((await viewOf(link, { op: "hostCapabilitiesGet" })).settings).toEqual({ browserUse: "native", computerUse: "native", revision: 0 });
    const saved = await viewOf(link, { op: "hostCapabilitiesSet", browser_use: "consensflow" });
    expect(saved.settings).toEqual({ browserUse: "consensflow", computerUse: "native", revision: 1 });
    // Not installed, and the host's to install: what picking ConsensFlow in the preview starts.
    expect(saved.browserRuntime).toMatchObject({ state: "missingRuntime", canAutoProvision: true, detail: HOST_NOT_INSTALLED, persistentBrowserKind: "vendorSigned", persistentBrowserLabel: "Google Chrome", persistentBrowserNotice: VENDOR_NOTICE, disposableVerified: false });

    const installing = viewOf(link, { op: "hostBrowserProvision" });
    await vi.advanceTimersByTimeAsync(FIXTURE_PROVISION_MS);
    const installed = await installing;
    expect(installed.settings.browserUse).toBe("consensflow");
    expect(installed.browserRuntime).toMatchObject({ state: "ready", canAutoProvision: false, installedPlaywrightVersion: "1.66.0", installedChromiumRevision: "1259", disposableVerified: true });
    expect(installed.browserRuntime?.detail).toBeUndefined();
    expect((await viewOf(link, { op: "hostCapabilitiesVerify" })).verifiedAtMs).toBeTypeOf("number");

    const browser = await link.request({ op: "browserAuthStatus" });
    expect(browser).toMatchObject({ kind: "browserAuth", session: { state: "idle", persistentBrowserKind: "vendorSigned", persistentBrowserLabel: "Google Chrome", persistentBrowserNotice: VENDOR_NOTICE } });
  });

  it("tells what a probe found of its desktop: a Mac at its screen, Accessibility granted and Screen Recording not", async () => {
    const link = fixtureLink();
    const answer = await link.request({ op: "hostCapabilitiesGet" });
    expect(answer).toMatchObject({
      kind: "hostCapabilities",
      view: { computerRuntime: { sessionClass: "macos-aqua", engineAvailable: true, semanticSupported: true, accessibilityGranted: true, screenRecordingGranted: false, relaunchRequired: false } },
    });
    const page = await mount(<CapabilitiesSection bridge={link} hostLabel="Local" />);
    expect(linesOf(diagnostic(page, "desktop"))[2]).toBe("Accessibility granted · Screen Recording not granted (optional) · granted to ConsensFlow.app");
  });

  it("has five of the seven harnesses installed, each with what the host would plan for it, and a note of nothing to act on", async () => {
    const view = await viewOf(fixtureLink(), { op: "hostCapabilitiesGet" });
    expect(got(view)).toEqual({
      "claude:browserUse": "native nativeNotProbed",
      "claude:computerUse": "native nativeNotProbed",
      "codex:browserUse": "native nativeNotProbed",
      "codex:computerUse": "native nativeNotProbed",
      "pi:browserUse": "none noNativeIntegration",
      "pi:computerUse": "none noNativeIntegration",
      "devin:browserUse": "native nativeNotProbed",
      "devin:computerUse": "native nativeNotProbed",
      "muse:browserUse": "none harnessNotInstalled",
      "muse:computerUse": "none harnessNotInstalled",
      "agy:browserUse": "none harnessNotInstalled",
      "agy:computerUse": "none harnessNotInstalled",
      "grok:browserUse": "native nativeNotProbed",
      "grok:computerUse": "none noNativeIntegration",
    });
    expect(view.rows.find((one) => one.reason === "nativeNotProbed")?.remediation).toBe(NATIVE_NOTE);
  });

  it("at ?preview=capabilities-ready, has both set to ConsensFlow, installed and checked: nothing needs attention, and no cell is marked for it", async () => {
    const link = preview("capabilities-ready");
    const view = await viewOf(link, { op: "hostCapabilitiesGet" });
    expect(view.settings).toMatchObject({ browserUse: "consensflow", computerUse: "consensflow" });
    expect(view.browserRuntime?.state).toBe("ready");
    expect(view.rows.filter((one) => one.reason !== "harnessNotInstalled").every((one) => one.effectiveIntegration === "consensflow" && one.state === "working")).toBe(true);

    const page = await mount(<CapabilitiesSection bridge={link} hostLabel="Local" />);
    expect(harnessesOf(page)).toEqual(["claude", "codex", "pi", "devin", "grok"]);
    expect(ticks(page)).toEqual([]);
    expect(coverage(page)).toEqual(["Claude Code", "Codex", "Pi", "Devin", "Grok Build"].map((name) => `${name}: Browser passed · Computer passed`));
    expect(page.querySelector('[data-attention="true"], .capability-coupled, .capability-problem')).toBeNull();
    expect(page.querySelector(".capability-absent")?.textContent).toBe("Not installed: Muse Code, Antigravity");
    expect(chipOf(page, "browserUse")?.textContent).toBe("Ready");
    expect(chipOf(page, "computerUse")?.textContent).toBe("Ready · screenshots optional");
    expect([...page.querySelectorAll("button")].map((one) => one.textContent)).toEqual(["Open CF4 browser", "Run checks"]);
  });

  it("at ?preview=capabilities-codex-missing, has no desktop engine: Codex keeps both of its own, and no Switch both would put that right", async () => {
    const link = preview("capabilities-codex-missing");
    const view = await viewOf(link, { op: "hostCapabilitiesGet" });
    expect(view.settings).toMatchObject({ browserUse: "consensflow", computerUse: "consensflow" });
    expect(view.computerRuntime?.engineAvailable).toBe(false);
    expect(got(view)).toMatchObject({
      "claude:browserUse": "consensflow verified",
      "claude:computerUse": "native engineMissing",
      // The row that would follow is kept with the one that cannot.
      "codex:browserUse": "native nativeCoupledReplacementNotReady",
      "codex:computerUse": "native engineMissing",
      "pi:computerUse": "none engineMissing",
    });

    const page = await mount(<CapabilitiesSection bridge={link} hostLabel="Local" />);
    expect(coupledOf(page).map((one) => one.dataset.reason)).toEqual(["nativeCoupledReplacementNotReady"]);
    expect(button(page, "Switch both")).toBeUndefined();
    expect(chipOf(page, "computerUse")?.textContent).toBe("Desktop engine not installed");
    expect(saidIn(cellOf(page, "codex", "browserUse")).problem).toBe("Kept with its Computer Use");
    expect(saidIn(cellOf(page, "codex", "computerUse")).problem).toBe("Engine not installed");
  });

  it("at ?preview=capabilities-codex-mixed, has one choice each way: Codex keeps both of its own until Switch both, which it then follows", async () => {
    const link = preview("capabilities-codex-mixed");
    const view = await viewOf(link, { op: "hostCapabilitiesGet" });
    expect(view.settings).toMatchObject({ browserUse: "consensflow", computerUse: "native" });
    expect(got(view)).toMatchObject({ "codex:browserUse": "native nativeCoupled", "codex:computerUse": "native nativeNotProbed", "claude:browserUse": "consensflow verified" });

    const page = await mount(<CapabilitiesSection bridge={link} hostLabel="Local" />);
    expect(coupledOf(page).map((one) => one.dataset.reason)).toEqual(["nativeCoupled"]);
    await press(button(page, "Switch both"));
    expect(coupledOf(page)).toEqual([]);
    expect(saidIn(cellOf(page, "codex", "browserUse")).integration).toBe("ConsensFlow");
    expect(saidIn(cellOf(page, "codex", "computerUse")).integration).toBe("ConsensFlow");
  });

  it("at ?preview=login-request, has a connected browser with a sign-in that Done or Dismiss ends, and nothing else", async () => {
    for (const op of ["browserLoginDone", "browserLoginDismiss"] as const) {
      const link = preview("login-request");
      const events: Array<{ state: string; running: boolean; pending: number | undefined }> = [];
      link.onEvent((event) => {
        if (event.event === "browserAuthChanged") {
          const { state, browserRunning, pendingLoginRequests } = event.session;
          events.push({ state, running: browserRunning, pending: pendingLoginRequests?.length });
        }
      });
      expect(await link.request({ op: "browserAuthStatus" })).toMatchObject({
        kind: "browserAuth",
        session: {
          state: "ready",
          browserRunning: true,
          pendingLoginRequests: [{ id: "login-1", origin: "https://accounts.example.com", requesters: [{ member: "w1", taskId: "T-4" }, { member: "w2", taskId: "T-9" }] }],
        },
      });
      expect(await link.request({ op: "browserAuthOpen", request_id: "login-1" })).toMatchObject({ kind: "browserAuth", session: { state: "ready", pendingLoginRequests: [{ id: "login-1" }] } });
      expect(await link.request({ op: "browserAuthOpen", request_id: "login-0" })).toMatchObject({ kind: "error", code: "login-request-cancelled" });
      const over = await link.request({ op, request_id: "login-1" });
      expect(over).toMatchObject({ kind: "browserAuth", session: { state: "ready", browserRunning: true } });
      expect(over.kind === "browserAuth" && over.session.pendingLoginRequests).toBeUndefined();
      await settle();
      expect(events).toEqual([
        { state: "ready", running: true, pending: 1 },
        { state: "ready", running: true, pending: undefined },
      ]);
    }
    // The plain preview has none.
    const plain = await fixtureLink().request({ op: "browserAuthStatus" });
    expect(plain.kind === "browserAuth" && plain.session.pendingLoginRequests).toBeUndefined();
  });

  it("at ?preview=browser-…, waits for its owner as the real one does: setup, Allow, connected; and Stop, Connect and Clear", async () => {
    const at = async (link: ReturnType<typeof preview>, request: HostRequest = { op: "browserAuthStatus" }) => {
      const answer = await link.request(request);
      return answer.kind === "browserAuth" ? [answer.session.state, answer.session.browserRunning] : answer;
    };
    const setup = preview("browser-setup");
    expect(await at(setup)).toEqual(["awaitingSetup", true]);
    expect(await at(setup, { op: "browserAuthOpen" })).toEqual(["awaitingAllow", true]);
    expect(await at(setup, { op: "browserAuthOpen" })).toEqual(["ready", true]);
    expect(await at(setup, { op: "browserAuthStop" })).toEqual(["stopped", false]);
    expect(await at(setup, { op: "browserAuthClear" })).toEqual(["idle", false]);

    const lost = preview("browser-disconnected");
    expect(await at(lost)).toEqual(["disconnected", true]);
    expect(await at(lost, { op: "browserLoginDone", request_id: "login-1" })).toMatchObject({ kind: "error", code: "browser-not-connected" });
    expect(await at(lost, { op: "browserAuthOpen" })).toEqual(["awaitingAllow", true]);
    expect(await at(preview("browser-allow"))).toEqual(["awaitingAllow", true]);

    const other = preview("browser-other-profile");
    expect(await at(other)).toEqual(["idle", false]);
    expect(await at(other, { op: "browserAuthOpen" })).toMatchObject({ kind: "error", code: "browser-unavailable", message: "The saved profile belongs to Microsoft Edge. Clear it to use Google Chrome." });
    expect(await other.request({ op: "browserAuthClear" })).toMatchObject({ kind: "browserAuth", session: { state: "idle", persistentBrowserKind: "vendorSigned", persistentBrowserLabel: "Google Chrome" } });
  });

  it("tells whoever opened Settings of the capabilities as the host answers them, and asks the host nothing more for it", async () => {
    const host = capabilitiesHost();
    const told: Array<[computerUse: string, revision: number]> = [];
    const page = await openCapabilities(host, { onCapabilitiesView: (view) => told.push([view.settings.computerUse, view.settings.revision]) });
    // As read when the section was first shown, then as the host answered the save.
    expect(told).toEqual([["native", 0]]);
    await press(option(page, "computerUse", "consensflow"));
    expect(told).toEqual([
      ["native", 0],
      ["consensflow", 1],
    ]);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet"]);
  });
});

describe("CapabilitiesSection, by itself", () => {
  it("tells whoever drew it of the capabilities each time the host answers with them", async () => {
    const host = capabilitiesHost({ computer: MAC_READY });
    const told: Array<[computerUse: string, revision: number, desktop: boolean]> = [];
    const page = await mount(
      <CapabilitiesSection bridge={host.bridge} hostLabel="Local" onCapabilitiesView={(view) => told.push([view.settings.computerUse, view.settings.revision, view.computerRuntime !== undefined])} />,
    );
    // Read, saved, checked: each as the host then holds it.
    expect(told).toEqual([["native", 0, true]]);
    await press(option(page, "computerUse", "consensflow"));
    expect(told.at(-1)).toEqual(["consensflow", 1, true]);
    await press(button(page, "Run checks"));
    expect(told).toHaveLength(3);
    // Not of a save the host refused: it holds what it held.
    host.refuseNext("hostCapabilitiesSet", "the settings file is read-only");
    await press(option(page, "computerUse", "native"));
    expect(told).toHaveLength(3);
  });

  it("tells whoever drew it of each save: sent, refused, or over", async () => {
    const host = capabilitiesHost();
    const states: string[] = [];
    const page = await mount(<CapabilitiesSection bridge={host.bridge} hostLabel="Local" onSaveState={(state) => states.push(state)} />);
    await press(option(page, "browserUse", "consensflow"));
    expect(states).toEqual(["saving", "idle"]);
    host.refuseNext("hostCapabilitiesSet", "no");
    await press(option(page, "browserUse", "native"));
    expect(states).toEqual(["saving", "idle", "saving", "refused"]);
    // A run of checks is no save: closing does not wait for it.
    await press(button(page, "Run checks"));
    expect(states).toEqual(["saving", "idle", "saving", "refused"]);
  });

  it("tells whoever drew it that a save is over before the install it starts, and nothing of the install", async () => {
    const host = capabilitiesHost({ runtime: MISSING_RUNTIME });
    const states: string[] = [];
    const page = await mount(<CapabilitiesSection bridge={host.bridge} hostLabel="Local" onSaveState={(state) => states.push(state)} />);
    const letGo = host.hold("hostBrowserProvision");
    await press(option(page, "browserUse", "consensflow"));
    expect(host.sent.at(-1)).toEqual({ op: "hostBrowserProvision" });
    expect(states).toEqual(["saving", "idle"]);
    letGo();
    await settle();
    expect(states).toEqual(["saving", "idle"]);
    // Nor of an install asked for by its button.
    host.become({ state: "failed", canAutoProvision: true });
    await press(option(page, "computerUse", "consensflow"));
    await press(button(page, "Repair runtime"));
    expect(states).toEqual(["saving", "idle", "saving", "idle"]);
  });
});

describe("Settings → Capabilities: Native source tooltips", () => {
  const triggerOf = (page: ParentNode, harness: string, kind: CapabilityKind) =>
    cellOf(page, harness, kind)?.querySelector<HTMLSpanElement>(".capability-integration") ?? null;
  const tipOf = (trigger: HTMLElement | null) => {
    const id = trigger?.getAttribute("aria-describedby");
    return id ? (document.getElementById(id) as HTMLElement | null) : null;
  };
  const rect = (left: number, top: number, width: number, height: number): DOMRect =>
    ({ left, top, width, height, right: left + width, bottom: top + height, x: left, y: top, toJSON: () => ({}) }) as DOMRect;

  it("renders a plain <span> untouched when nativeSources is absent, empty, or integration is not Native", async () => {
    const host = capabilitiesHost({
      rows: () => [
        row("claude", "browserUse"),
        row("claude", "computerUse", { nativeSources: [] }),
        row("codex", "browserUse", {
          chosen: "consensflow",
          effectiveIntegration: "consensflow",
          reason: "launchConfigured",
          nativeSources: [{ name: "chrome", kind: "plugin", configSource: "codexConfigToml", onSwitchToConsensflow: "autoDisabled" }],
        }),
        row("codex", "computerUse", { chosen: "consensflow", effectiveIntegration: "consensflow", reason: "launchConfigured" }),
      ],
    });
    const page = await openCapabilities(host);
    for (const [harness, kind] of [
      ["claude", "browserUse"],
      ["claude", "computerUse"],
      ["codex", "browserUse"],
    ] as const) {
      const trigger = triggerOf(page, harness, kind);
      expect(trigger?.tagName).toBe("SPAN");
      expect(trigger?.dataset.hasTip).toBeUndefined();
      expect(trigger?.getAttribute("tabindex")).toBeNull();
      expect(trigger?.getAttribute("aria-describedby")).toBeNull();
    }
    expect(page.querySelector(".capability-native-tips")).toBeNull();
    expect(buttonsOf(page)).toEqual(["Run checks"]);
  });

  it("renders tooltips outside .capability-table and .capabilities as a direct .settings-panel child with upfront ARIA wiring and no extra buttons", async () => {
    const source: HarnessNativeSource = {
      name: "claude-in-chrome",
      kind: "builtInEnabledProject",
      configSource: "claudeProjectConfig",
      onSwitchToConsensflow: "autoDisabled",
    };
    const host = capabilitiesHost({
      rows: () => [row("claude", "browserUse", { nativeSources: [source] }), row("claude", "computerUse")],
    });
    const page = await openCapabilities(host);

    const trigger = triggerOf(page, "claude", "browserUse");
    expect(trigger?.tagName).toBe("SPAN");
    expect(trigger?.textContent).toBe("Native");
    expect(trigger?.dataset.integration).toBe("native");
    expect(trigger?.dataset.hasTip).toBe("true");
    expect(trigger?.tabIndex).toBe(0);
    expect(buttonsOf(page)).toEqual(["Run checks"]);

    const tip = tipOf(trigger);
    expect(tip).not.toBeNull();
    expect(tip?.getAttribute("role")).toBe("tooltip");
    expect(tip?.className).toBe("capability-native-tip");
    expect(tip?.dataset.open).toBeUndefined();

    // Outside .capability-table and .capabilities, directly inside .settings-panel after footer, still in dialog.app-settings.
    const tipsLayer = tip?.parentElement;
    expect(tipsLayer?.className).toBe("capability-native-tips");
    expect(tipsLayer?.parentElement?.className).toBe("settings-panel");
    expect(tipsLayer?.previousElementSibling?.className).toBe("settings-foot");
    expect(tipsLayer?.closest(".capabilities")).toBeNull();
    expect(tipsLayer?.closest(".capability-table")).toBeNull();
    expect(tipsLayer?.closest("dialog.app-settings")).not.toBeNull();

    // Preserves existing table/panel copy invariants.
    expect(panel(page)?.textContent).not.toContain(MACHINE);
    expect(panel(page)?.textContent).not.toMatch(/verif/i);
    expect(panel(page)?.textContent).not.toContain("What to do");
    expect(panel(page)?.textContent).not.toMatch(/\bEnabled\b/);
    expect(panel(page)?.textContent).not.toContain("bundles Browser Use and Computer Use together");

    const sheet = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../styles/capabilities.css"), "utf8");
    expect(sheet).toContain('.capability-integration[data-has-tip="true"]');
    expect(sheet).toContain("text-decoration: underline dotted var(--line);");
    expect(sheet).toContain("cursor: help;");
    expect(sheet).toContain(".capability-native-tip");
    expect(sheet).toContain("position: fixed;");
  });

  it("opens on hover, stays open across the 150 ms pointer-leave bridge into the tooltip, and closes after leaving the tooltip", async () => {
    const host = capabilitiesHost({
      rows: () => [
        row("claude", "browserUse", {
          nativeSources: [{ name: "claude-in-chrome", kind: "builtInEnabledGlobal", configSource: "claudeJson", onSwitchToConsensflow: "autoDisabled" }],
        }),
        row("claude", "computerUse"),
      ],
    });
    const page = await openCapabilities(host);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const trigger = triggerOf(page, "claude", "browserUse")!;
    const tip = tipOf(trigger)!;
    expect(tip.dataset.open).toBeUndefined();

    await act(async () => {
      trigger.dispatchEvent(new MouseEvent("mouseover", { bubbles: true }));
    });
    expect(tip.dataset.open).toBe("true");

    // Leave trigger toward the tooltip: stays open for the 150 ms bridge.
    await act(async () => {
      trigger.dispatchEvent(new MouseEvent("mouseout", { bubbles: true, relatedTarget: document.body }));
    });
    await act(async () => {
      vi.advanceTimersByTime(100);
    });
    expect(tip.dataset.open).toBe("true");

    // Enter tooltip before 150 ms expires: cancels timer and stays open indefinitely while hovered.
    await act(async () => {
      tip.dispatchEvent(new MouseEvent("mouseover", { bubbles: true }));
    });
    await act(async () => {
      vi.advanceTimersByTime(500);
    });
    expect(tip.dataset.open).toBe("true");

    // Leave tooltip: closes after 150 ms.
    await act(async () => {
      tip.dispatchEvent(new MouseEvent("mouseout", { bubbles: true, relatedTarget: document.body }));
    });
    await act(async () => {
      vi.advanceTimersByTime(149);
    });
    expect(tip.dataset.open).toBe("true");
    await act(async () => {
      vi.advanceTimersByTime(1);
    });
    expect(tip.dataset.open).toBeUndefined();
  });

  it("opens on keyboard focus and click, and closes on blur", async () => {
    const host = capabilitiesHost({
      rows: () => [
        row("claude", "browserUse", {
          nativeSources: [{ name: "claude-in-chrome", kind: "builtInAvailable", configSource: "builtIn", onSwitchToConsensflow: "autoDisabled" }],
        }),
        row("claude", "computerUse"),
      ],
    });
    const page = await openCapabilities(host);
    const trigger = triggerOf(page, "claude", "browserUse")!;
    const tip = tipOf(trigger)!;

    await act(async () => {
      trigger.focus();
    });
    expect(tip.dataset.open).toBe("true");

    await act(async () => {
      trigger.blur();
    });
    expect(tip.dataset.open).toBeUndefined();

    // Tap/click focuses the trigger and opens the tooltip.
    await act(async () => {
      trigger.click();
    });
    expect(document.activeElement).toBe(trigger);
    expect(tip.dataset.open).toBe("true");
  });

  it("dismisses only the open tooltip on first Escape without closing AppSettingsDialog, while keeping trigger focus", async () => {
    let closed = 0;
    const host = capabilitiesHost({
      rows: () => [
        row("claude", "browserUse", {
          nativeSources: [{ name: "claude-in-chrome", kind: "builtInEnabledGlobal", configSource: "claudeJson", onSwitchToConsensflow: "autoDisabled" }],
        }),
        row("claude", "computerUse"),
      ],
    });
    const page = await openCapabilities(host, { onClose: () => (closed += 1) });
    const dialog = page.querySelector<HTMLDialogElement>("dialog.app-settings")!;
    const trigger = triggerOf(page, "claude", "browserUse")!;
    const tip = tipOf(trigger)!;

    await act(async () => {
      trigger.focus();
    });
    expect(tip.dataset.open).toBe("true");

    let reachedDialog = 0;
    const onDialogKey = () => {
      reachedDialog += 1;
    };
    dialog.addEventListener("keydown", onDialogKey);

    const firstEscape = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    await act(async () => {
      trigger.dispatchEvent(firstEscape);
    });
    expect(firstEscape.defaultPrevented).toBe(true);
    expect(reachedDialog).toBe(0);
    expect(tip.dataset.open).toBeUndefined();
    expect(closed).toBe(0);
    expect(dialog.open).toBe(true);
    expect(document.activeElement).toBe(trigger);

    // Once dismissed, a second Escape is not intercepted by the tooltip handler.
    const secondEscape = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    await act(async () => {
      trigger.dispatchEvent(secondEscape);
    });
    expect(secondEscape.defaultPrevented).toBe(false);
    expect(reachedDialog).toBe(1);
    dialog.removeEventListener("keydown", onDialogKey);
  });

  it("positions the tooltip below by default, flips above near the bottom edge, clamps horizontally, and updates on scroll and resize", async () => {
    const host = capabilitiesHost({
      rows: () => [
        row("claude", "browserUse", {
          nativeSources: [{ name: "claude-in-chrome", kind: "builtInEnabledProject", configSource: "claudeProjectConfig", onSwitchToConsensflow: "autoDisabled" }],
        }),
        row("claude", "computerUse"),
      ],
    });
    const page = await openCapabilities(host);
    const dialog = page.querySelector<HTMLDialogElement>("dialog.app-settings")!;
    const scrollBody = page.querySelector<HTMLElement>(".settings-panel-body")!;
    const trigger = triggerOf(page, "claude", "browserUse")!;
    const tip = tipOf(trigger)!;

    let triggerRect = rect(400, 200, 48, 20);
    vi.spyOn(dialog, "getBoundingClientRect").mockImplementation(() => rect(100, 50, 900, 700));
    vi.spyOn(scrollBody, "getBoundingClientRect").mockImplementation(() => rect(100, 140, 900, 540));
    vi.spyOn(trigger, "getBoundingClientRect").mockImplementation(() => triggerRect);
    vi.spyOn(tip, "getBoundingClientRect").mockImplementation(() => rect(0, 0, 320, 90));

    // Room below: opens below trigger at trigger.bottom + 8.
    await act(async () => {
      trigger.focus();
    });
    expect(tip.dataset.placement).toBe("below");
    expect(tip.style.top).toBe("228px");
    expect(tip.style.left).toBe("400px");

    // Scroll near the bottom & right edge of dialog: flips above and clamps left inside dialog.
    triggerRect = rect(820, 650, 48, 20);
    await act(async () => {
      scrollBody.dispatchEvent(new Event("scroll"));
    });
    expect(tip.dataset.placement).toBe("above");
    expect(tip.style.top).toBe("552px");
    // dialog.right (1000) - margin (12) - tipWidth (320) = 668
    expect(tip.style.left).toBe("668px");

    // Window resize re-clamps position.
    triggerRect = rect(300, 300, 48, 20);
    await act(async () => {
      window.dispatchEvent(new Event("resize"));
    });
    expect(tip.dataset.placement).toBe("below");
    expect(tip.style.top).toBe("328px");
    expect(tip.style.left).toBe("300px");

    // Scrolling the trigger out of the scroll viewport closes the tooltip.
    triggerRect = rect(300, 90, 48, 20);
    await act(async () => {
      scrollBody.dispatchEvent(new Event("scroll"));
    });
    expect(tip.dataset.open).toBeUndefined();
  });

  it("renders accurate copy for all 6 NativeSourceKind values, config names, classifiers, and all 5 switch behaviors", async () => {
    const host = capabilitiesHost({
      rows: () => [
        // builtInAvailable + autoDisabled
        row("claude", "browserUse", {
          nativeSources: [{ name: "claude-in-chrome", kind: "builtInAvailable", configSource: "builtIn", onSwitchToConsensflow: "autoDisabled" }],
        }),
        // builtInEnabledProject + builtInEnabledGlobal (claudeJson)
        row("claude", "computerUse", {
          nativeSources: [
            { name: "computer-use", kind: "builtInEnabledProject", configSource: "claudeProjectConfig", onSwitchToConsensflow: "autoDisabled" },
            { name: "plugin:playwright:playwright", classifier: "@playwright/mcp", kind: "plugin", configSource: "claudeSettingsJson", onSwitchToConsensflow: "autoDisabled" },
          ],
        }),
        // Mixed switch behaviors on Codex: plugin (autoDisabled), node_repl (autoServiceStripped), personalMcp (manualDisableRequired)
        row("codex", "browserUse", {
          nativeSources: [
            { name: "chrome", kind: "plugin", configSource: "codexConfigToml", onSwitchToConsensflow: "autoDisabled" },
            { name: "node_repl", kind: "builtInEnabledGlobal", configSource: "codexConfigToml", onSwitchToConsensflow: "autoServiceStripped" },
            { name: "my.pw", classifier: "@playwright/mcp", kind: "personalMcp", configSource: "codexConfigToml", onSwitchToConsensflow: "manualDisableRequired" },
          ],
        }),
        row("codex", "computerUse", {
          nativeSources: [{ name: "cua_repl", kind: "builtInEnabledGlobal", configSource: "codexConfigToml", onSwitchToConsensflow: "autoDisabledWhenBothConsensFlow" }],
        }),
        // Pi browser personalMcp with toolsExcludedServerStarts, Pi computer personalMcp with manualDisableRequired
        row("pi", "browserUse", {
          nativeSources: [{ name: "my-pw", classifier: "@playwright/mcp", kind: "personalMcp", configSource: "piMcpJson", onSwitchToConsensflow: "toolsExcludedServerStarts" }],
        }),
        row("pi", "computerUse", {
          nativeSources: [{ name: "my-cua", classifier: "cua-driver", kind: "personalMcp", configSource: "piMcpJson", onSwitchToConsensflow: "manualDisableRequired" }],
        }),
        // Muse builtInEnabledEnv + builtInEnabledGlobal (settings.json) sharing autoDisabledWhenBothConsensFlow
        row("muse", "browserUse", {
          nativeSources: [
            { name: "muse:browser", kind: "builtInEnabledEnv", configSource: "museEnv", onSwitchToConsensflow: "autoDisabledWhenBothConsensFlow" },
            { name: "muse:browser", kind: "builtInEnabledGlobal", configSource: "museSettingsJson", onSwitchToConsensflow: "autoDisabledWhenBothConsensFlow" },
          ],
        }),
        // Devin personalMcp in config.json
        row("devin", "browserUse", {
          nativeSources: [{ name: "devin-pw", kind: "personalMcp", configSource: "devinConfigJson", onSwitchToConsensflow: "manualDisableRequired" }],
        }),
        // Antigravity builtInEnabledGlobal (builtIn -> always included) + personalMcp in mcp_config.json
        row("agy", "browserUse", {
          nativeSources: [
            { name: "subagent:browser", kind: "builtInEnabledGlobal", configSource: "builtIn", onSwitchToConsensflow: "autoDisabled" },
            { name: "ext-pw", kind: "personalMcp", configSource: "agyMcpConfigJson", onSwitchToConsensflow: "manualDisableRequired" },
          ],
        }),
        // Grok Build personalMcp in config.toml: a denied browser server still starts, a desktop one has to be removed
        row("grok", "browserUse", {
          nativeSources: [{ name: "grok-pw", classifier: "@playwright/mcp", kind: "personalMcp", configSource: "grokConfigToml", onSwitchToConsensflow: "toolsExcludedServerStarts" }],
        }),
        row("grok", "computerUse", {
          nativeSources: [{ name: "grok-cua", classifier: "cua-driver", kind: "personalMcp", configSource: "grokConfigToml", onSwitchToConsensflow: "manualDisableRequired" }],
        }),
        // Claude global in .claude.json via agy computer slot check
        row("agy", "computerUse", {
          nativeSources: [{ name: "claude-in-chrome", kind: "builtInEnabledGlobal", configSource: "claudeJson", onSwitchToConsensflow: "autoDisabled" }],
        }),
      ],
    });
    const page = await openCapabilities(host);

    const tipText = (harness: string, kind: CapabilityKind) => tipOf(triggerOf(page, harness, kind))?.textContent ?? "";

    // builtInAvailable + autoDisabled
    const claudeBrowserTip = tipOf(triggerOf(page, "claude", "browserUse"))!;
    expect(claudeBrowserTip.querySelector("code")?.textContent).toBe("claude-in-chrome");
    expect(claudeBrowserTip.textContent).toContain("Built-in claude-in-chrome — available on demand, not enabled in config.");
    expect(claudeBrowserTip.textContent).toContain("Switching to ConsensFlow turns it off automatically at launch.");

    // builtInEnabledProject + plugin with classifier sharing one footer
    const claudeComputerTip = tipOf(triggerOf(page, "claude", "computerUse"))!;
    expect(claudeComputerTip.textContent).toContain("Built-in computer-use — enabled per-project in .claude.json.");
    expect(claudeComputerTip.textContent).toContain("Plugin plugin:playwright:playwright (@playwright/mcp) — enabled in settings.json.");
    expect(claudeComputerTip.querySelectorAll(".capability-native-tip-switch")).toHaveLength(1);
    expect(claudeComputerTip.querySelector(".capability-native-tip-switch")?.textContent).toBe("Switching to ConsensFlow turns it off automatically at launch.");

    // Mixed switch behaviors render concise per-source switch lines and no single shared footer
    const codexBrowserTip = tipOf(triggerOf(page, "codex", "browserUse"))!;
    expect(codexBrowserTip.querySelector(".capability-native-tip-switch")).toBeNull();
    expect([...codexBrowserTip.querySelectorAll(".capability-native-tip-item-switch")].map((one) => one.textContent)).toEqual([
      "Switching to ConsensFlow turns it off automatically at launch.",
      "Switching to ConsensFlow strips its browser/desktop trusted services automatically at launch.",
      "Switching to ConsensFlow cannot turn it off automatically — disable or remove it in config.toml first.",
    ]);
    expect(codexBrowserTip.textContent).toContain("Plugin chrome — enabled in config.toml.");
    expect(codexBrowserTip.textContent).toContain("Built-in node_repl — enabled globally in config.toml.");
    expect(codexBrowserTip.textContent).toContain("Personal MCP my.pw (@playwright/mcp) — enabled in config.toml.");

    // Codex coupled switch behavior
    expect(tipText("codex", "computerUse")).toContain("Built-in cua_repl — enabled globally in config.toml.");
    expect(tipText("codex", "computerUse")).toContain("Switching both Browser Use and Computer Use to ConsensFlow turns it off automatically at launch.");

    // Pi toolsExcludedServerStarts vs manualDisableRequired
    expect(tipText("pi", "browserUse")).toContain("Personal MCP my-pw (@playwright/mcp) — enabled in mcp.json.");
    expect(tipText("pi", "browserUse")).toContain("Switching to ConsensFlow excludes its tools automatically at launch (the server still starts passively, unused).");
    expect(tipText("pi", "computerUse")).toContain("Personal MCP my-cua (cua-driver) — enabled in mcp.json.");
    expect(tipText("pi", "computerUse")).toContain("Switching to ConsensFlow cannot turn it off automatically — disable or remove it in mcp.json first.");

    // Muse builtInEnabledEnv + builtInEnabledGlobal (settings.json)
    const museBrowserTip = tipOf(triggerOf(page, "muse", "browserUse"))!;
    expect(museBrowserTip.textContent).toContain("Built-in muse:browser — enabled in environment (MUSE_EXPERIMENTAL_CUA).");
    expect(museBrowserTip.textContent).toContain("Built-in muse:browser — enabled globally in settings.json.");
    expect(museBrowserTip.querySelectorAll(".capability-native-tip-switch")).toHaveLength(1);

    // Devin config.json
    expect(tipText("devin", "browserUse")).toContain("Personal MCP devin-pw — enabled in config.json.");
    expect(tipText("devin", "browserUse")).toContain("disable or remove it in config.json first.");

    // Antigravity builtIn (always included) + mcp_config.json, and claudeJson global
    expect(tipText("agy", "browserUse")).toContain("Built-in subagent:browser (always included).");
    expect(tipText("agy", "browserUse")).toContain("Personal MCP ext-pw — enabled in mcp_config.json.");
    expect(tipText("agy", "computerUse")).toContain("Built-in claude-in-chrome — enabled globally in .claude.json.");

    // Grok Build config.toml
    expect(tipText("grok", "browserUse")).toContain("Personal MCP grok-pw (@playwright/mcp) — enabled in config.toml.");
    expect(tipText("grok", "browserUse")).toContain("Switching to ConsensFlow excludes its tools automatically at launch (the server still starts passively, unused).");
    expect(tipText("grok", "computerUse")).toContain("Personal MCP grok-cua (cua-driver) — enabled in config.toml.");
    expect(tipText("grok", "computerUse")).toContain("disable or remove it in config.toml first.");

    // Global invariants still hold with all 6 kinds and 5 switch behaviors rendered.
    expect(panel(page)?.textContent).not.toMatch(/verif/i);
    expect(panel(page)?.textContent).not.toContain("What to do");
    expect(panel(page)?.textContent).not.toMatch(/\bEnabled\b/);
    expect(panel(page)?.textContent).not.toContain(MACHINE);
  });

  it("populates display-safe nativeSources examples in fixtureLink without changing existing table semantics", async () => {
    const link = fixtureLink();
    const page = await mount(<CapabilitiesSection bridge={link} hostLabel="Local" />);
    const claudeBrowser = triggerOf(page, "claude", "browserUse");
    const claudeComputer = triggerOf(page, "claude", "computerUse");
    const codexBrowser = triggerOf(page, "codex", "browserUse");
    const devinBrowser = triggerOf(page, "devin", "browserUse");

    expect(claudeBrowser?.dataset.hasTip).toBe("true");
    expect(tipOf(claudeBrowser)?.textContent).toContain("Built-in claude-in-chrome — enabled per-project in .claude.json.");
    expect(tipOf(claudeComputer)?.textContent).toContain("Built-in computer-use — available on demand, not enabled in config.");
    expect(tipOf(codexBrowser)?.textContent).toContain("Plugin chrome — enabled in config.toml.");
    expect(tipOf(codexBrowser)?.textContent).toContain("Built-in cua_repl — enabled globally in config.toml.");
    expect(tipOf(devinBrowser)?.textContent).toContain("Personal MCP playwright (@playwright/mcp) — enabled in config.json.");
    expect(tipOf(triggerOf(page, "grok", "browserUse"))?.textContent).toContain("Personal MCP playwright (@playwright/mcp) — enabled in config.toml.");
  });
});
