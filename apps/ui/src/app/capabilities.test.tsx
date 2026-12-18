// @vitest-environment jsdom
// Settings → Capabilities (BCU-07): two choices for a host, Browser Use and Computer Use, each
// Native or ConsensFlow, saved the moment one is picked; under them the host's table of what
// each of the six harnesses gets, and one Verify. Not drawn, and the host not asked, before the
// section is first shown, and never on a host too old for it.
//
// Choosing ConsensFlow for Browser Use also has the host install ConsensFlow's browser runtime
// (m-5361, Choice B), and the section keeps apart what Verify checks (disposable sessions) and
// the browser signed-in sessions run in (G1).
//
// Under the browser's, what the host's probe found of ConsensFlow's desktop control (BCU-09): the
// session, the engine, and on macOS the two permissions kept apart. Still two choices and no more.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BrowserRuntimeState } from "../bindings/BrowserRuntimeState";
import type { BrowserRuntimeStatusView } from "../bindings/BrowserRuntimeStatusView";
import type { CapabilityKind } from "../bindings/CapabilityKind";
import type { DesktopReadinessView } from "../bindings/DesktopReadinessView";
import type { HarnessCapabilityRow } from "../bindings/HarnessCapabilityRow";
import type { HostCapabilitiesView } from "../bindings/HostCapabilitiesView";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { Bridge } from "../host/bridge";
import { FIXTURE_PROVISION_MS, fixtureLink } from "../host/fixture";
import type { HostIdentityInfo } from "../host/link";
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
const NEW_HOST = hostWith("global-rules", "host-capabilities");
const OLD_HOST = hostWith("global-rules");

const HARNESSES = ["claude", "codex", "pi", "devin", "muse", "agy"] as const;
const KINDS: readonly CapabilityKind[] = ["browserUse", "computerUse"];
const MACHINE = "mac (macos/aarch64)";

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
/** A ready host that names no browser for signed-in sessions: one on Chrome for Testing, or with none. */
const { persistentBrowserLabel: _unnamed, ...UNNAMED_RUNTIME } = READY_RUNTIME;
/** The host's own words (`cf-host`): of a runtime not installed, of one being installed, of a machine with no Node.js and what to do about it. */
const HOST_NOT_INSTALLED = "ConsensFlow's host-private browser runtime is not installed yet. Run setup from Host Settings to install it automatically.";
const HOST_INSTALLING = "Installing ConsensFlow's host-private browser runtime and Chrome for Testing.";
const HOST_NO_NODE = "Node.js 20 or newer was not found on this host.";
const NEEDS_NODE = "Install Node.js 20 or newer (including npm) on this host.";
/** What it says of the vendor's browser, and of Chrome for Testing. */
const VENDOR_NOTICE = "Using Google Chrome with ConsensFlow's isolated host profile directory (never touches personal browser profiles).";
const CFT_NOTICE = "Using Chrome for Testing (trusted content only; no vendor auto-updates). Install a signed production browser (Chrome, Edge, or Brave) on this host for general real-account browsing.";

/**
 * A host that keeps the two choices as the real one does (a save changes the one it names and
 * counts a revision) and answers each of its requests with the whole view. `rows` says what its
 * table holds for the choices it has; `verified` is what a Verify finds. Given a `runtime`, it
 * tells of ConsensFlow's browser runtime too, as a host that knows of one does: an install makes
 * it ready, and a Verify of a ready one verifies its disposable sessions. Given a `computer`, it
 * tells what its probe found of ConsensFlow's desktop control. It can be slow to answer (`hold`),
 * refuse (`refuseNext`), and change its runtime by itself (`become`).
 */
function capabilitiesHost(
  opts: {
    rows?: (settings: HostCapabilitiesView["settings"]) => HarnessCapabilityRow[];
    verified?: (settings: HostCapabilitiesView["settings"]) => HarnessCapabilityRow[];
    facts?: Partial<Pick<HostCapabilitiesView, "hostPlatform" | "isHeadless" | "authBrowserSupported">>;
    settings?: Partial<HostCapabilitiesView["settings"]>;
    runtime?: BrowserRuntimeStatusView;
    computer?: DesktopReadinessView;
  } = {},
) {
  const sent: CapabilitiesRequest[] = [];
  let settings: HostCapabilitiesView["settings"] = { browserUse: "native", computerUse: "native", revision: 0, ...opts.settings };
  let runtime = opts.runtime;
  let verifiedAtMs: number | undefined;
  const plain = (now: HostCapabilitiesView["settings"]) =>
    HARNESSES.flatMap((harness) => KINDS.map((kind) => row(harness, kind, { chosen: now[kind], effectiveIntegration: now[kind], reason: now[kind] === "native" ? "nativeNotProbed" : "launchConfigured" })));
  const held = new Map<CapabilitiesRequest["op"], Promise<void>>();
  const refusals = new Map<CapabilitiesRequest["op"], string>();
  const view = (): HostCapabilitiesView => ({
    settings,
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
      if (req.call.call === "globalRulesGet") {
        return { kind: "board", reply: { reply: "globalRules", settings: { rules: { all: "", roles: [] }, blockMaxBytes: 2500 } } };
      }
      return { kind: "ok" };
    }
    if (!aboutCapabilities(req)) {
      return { kind: "ok" };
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
      settings = { browserUse: req.browser_use ?? settings.browserUse, computerUse: req.computer_use ?? settings.computerUse, revision: settings.revision + 1 };
      // What a Verify found is of the choices it was run for.
      verifiedAtMs = undefined;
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

const tab = (page: ParentNode) => page.querySelector<HTMLButtonElement>("#settings-tab-capabilities");
const panel = (page: ParentNode) => page.querySelector<HTMLElement>("#settings-panel-capabilities");
const button = (page: ParentNode, words: string) => [...page.querySelectorAll<HTMLButtonElement>("button")].find((one) => one.textContent?.trim() === words);
const option = (page: ParentNode, kind: CapabilityKind, mode: "native" | "consensflow") =>
  page.querySelector<HTMLInputElement>(`.capability-choice[data-capability="${kind}"] input[value="${mode}"]`);
/** Whether a choice says it takes no pick now. It stays in reach of the keyboard all the same. */
const locked = (input: HTMLInputElement | null | undefined) => input?.getAttribute("aria-disabled") === "true";
const rowOf = (page: ParentNode, harness: string, kind: CapabilityKind) => page.querySelector<HTMLTableRowElement>(`tr[data-harness="${harness}"][data-capability="${kind}"]`);
const alertOf = (page: ParentNode) => panel(page)?.querySelector('[role="alert"]')?.textContent ?? null;
const statusOf = (page: ParentNode) => panel(page)?.querySelector('.settings-foot [role="status"]')?.textContent ?? null;
const opsOf = (host: ReturnType<typeof capabilitiesHost>) => host.sent.map((one) => one.op);
const runtimeOf = (page: ParentNode) => page.querySelector<HTMLElement>(".capability-runtime");
/** The three lines of the runtime's summary, by what each is headed. */
const factOf = (page: ParentNode, heading: string) => [...page.querySelectorAll<HTMLElement>(".capability-runtime-facts > div")].find((one) => one.querySelector("dt")?.textContent === heading)?.querySelector("dd") ?? null;
const runtimeState = (page: ParentNode) => factOf(page, "Automation runtime")?.querySelector<HTMLElement>(".capability-runtime-state");
/** What is said of the runtime's state: the host's words, or the window's where it sends none. */
const runtimeMeans = (page: ParentNode) => factOf(page, "Automation runtime")?.querySelector(".capability-runtime-means")?.textContent;
const signedIn = (page: ParentNode) => factOf(page, "Signed-in browsing")?.querySelector<HTMLElement>(".persistent-browser");
const INSTALLING = "Installing ConsensFlow browser runtime on Local…";

/** Settings, opened on Global rules, then brought to Capabilities. */
async function openCapabilities(host: ReturnType<typeof capabilitiesHost>, props: Partial<React.ComponentProps<typeof AppSettingsDialog>> = {}): Promise<HTMLElement> {
  const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} {...props} />);
  await press(tab(page));
  return page;
}

describe("Settings → Capabilities", () => {
  it("is not drawn, and the host not asked, before it is first shown", async () => {
    const host = capabilitiesHost();
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} onClose={() => undefined} />);
    expect([...page.querySelectorAll('[role="tab"]')].map((one) => one.textContent)).toEqual(["Global rules", "Specs defaults", "Capabilities"]);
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
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" host={NEW_HOST} initialSection="capabilities" onClose={() => undefined} />);
    expect(tab(page)?.getAttribute("aria-selected")).toBe("true");
    expect(host.sent).toEqual([{ op: "hostCapabilitiesGet" }]);
    expect(rowOf(page, "claude", "browserUse")).not.toBeNull();
  });

  it("on a host too old for capability settings, says so and asks it nothing", async () => {
    const host = capabilitiesHost();
    let opened = 0;
    const page = await mount(<AppSettingsDialog bridge={host.bridge} hostLabel="Old Box" isRemote host={OLD_HOST} onOpenMachineSettings={() => (opened += 1)} onClose={() => undefined} />);
    // Said in its own section, when that is shown: not over the others.
    expect(page.textContent).not.toContain("too old");
    await press(tab(page));
    expect(panel(page)?.textContent).toContain("This host is too old for capability settings");
    expect(panel(page)?.textContent).toContain("The host on Old Box does not know Browser Use and Computer Use settings yet. Update it");
    expect(panel(page)?.querySelector("input")).toBeNull();
    expect(button(panel(page) as HTMLElement, "Verify")).toBeUndefined();
    await press(button(panel(page) as HTMLElement, "Machine settings…"));
    expect(opened).toBe(1);
    expect(host.sent).toEqual([]);
  });

  it("does not call a host too old because the connection dropped for a moment", async () => {
    const host = capabilitiesHost();
    const page = await openCapabilities(host);
    // Not connected: the window knows no host, so nothing it can do either.
    await show(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" connected={false} onClose={() => undefined} />);
    expect(panel(page)?.textContent).not.toContain("too old");
    expect(rowOf(page, "claude", "browserUse")).not.toBeNull();
    expect(locked(option(page, "browserUse", "consensflow"))).toBe(true);
    expect(button(page, "Verify")?.disabled).toBe(true);
    expect(panel(page)?.querySelector(".settings-foot-status")?.textContent).toContain("Not connected to the host");
    // A pick made all the same is not sent to a host that is not there, and is not shown as made.
    await press(option(page, "browserUse", "consensflow"));
    expect(option(page, "browserUse", "native")?.checked).toBe(true);
    await show(<AppSettingsDialog bridge={host.bridge} hostLabel="Local" connected host={NEW_HOST} onClose={() => undefined} />);
    expect(locked(option(page, "browserUse", "consensflow"))).toBe(false);
    expect(button(page, "Verify")?.disabled).toBe(false);
    expect(host.sent).toEqual([{ op: "hostCapabilitiesGet" }]);
  });

  it("offers two choices, each Native or ConsensFlow, and nothing else to set", async () => {
    const host = capabilitiesHost();
    const page = await openCapabilities(host);
    const choices = [...page.querySelectorAll<HTMLFieldSetElement>(".capability-choice")];
    expect(choices.map((one) => one.querySelector("legend")?.textContent)).toEqual(["Browser Use", "Computer Use"]);
    for (const choice of choices) {
      expect([...choice.querySelectorAll(".capability-option")].map((one) => one.textContent)).toEqual(["Native", "ConsensFlow"]);
      expect([...choice.querySelectorAll<HTMLInputElement>('input[type="radio"]')].map((one) => [one.value, one.checked])).toEqual([
        ["native", true],
        ["consensflow", false],
      ]);
    }
    // No engine, transport or test-framework picker, no key to type, nothing per project or agent.
    expect(panel(page)?.querySelectorAll("select, textarea")).toHaveLength(0);
    expect(panel(page)?.querySelectorAll("input")).toHaveLength(4);
    expect(panel(page)?.querySelectorAll('input:not([type="radio"])')).toHaveLength(0);
    expect([...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => one.textContent)).toEqual(["Verify"]);
    expect(panel(page)?.textContent).not.toMatch(/api key|engine picker|transport/i);
  });

  it("says what the host is: its platform, whether it has a desktop, and whether it can keep a signed-in browser", async () => {
    const page = await openCapabilities(capabilitiesHost());
    const facts = (at: ParentNode) => [...at.querySelectorAll(".capability-facts > li")].map((one) => one.textContent);
    expect(facts(page)).toEqual(["Platform macos/aarch64", "Desktop session", "Signed-in CF4 browser supported", "Revision 0"]);
    expect(page.querySelector('.capability-facts > li[data-tone="warn"]')).toBeNull();

    act(() => root?.unmount());
    document.body.replaceChildren();
    const headless = await openCapabilities(capabilitiesHost({ facts: { hostPlatform: "linux/x86_64", isHeadless: true, authBrowserSupported: false } }));
    expect(facts(headless)).toEqual(["Platform linux/x86_64", "Headless: no desktop session", "Signed-in CF4 browser not supported", "Revision 0"]);
    expect(headless.querySelectorAll('.capability-facts > li[data-tone="warn"]')).toHaveLength(2);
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
    expect(page.querySelector(".capability-facts")?.textContent).toContain("Revision 1");
    // The table is the host's, as it answered the save.
    expect(rowOf(page, "claude", "browserUse")?.querySelector(".capability-integration")?.textContent).toBe("ConsensFlow");
    expect(rowOf(page, "claude", "computerUse")?.querySelector(".capability-integration")?.textContent).toBe("Native");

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
    expect(button(page, "Verify")?.disabled).toBe(true);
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
    expect(page.querySelector(".capability-facts")?.textContent).toContain("Revision 0");
    expect(said).toEqual([]);

    // Picked again, it is sent again, and what was said of the refusal is over.
    await press(option(page, "computerUse", "consensflow"));
    expect(alertOf(page)).toBeNull();
    expect(option(page, "computerUse", "consensflow")?.checked).toBe(true);
    expect(statusOf(page)).toBe("Saved. Computer Use on Local is now ConsensFlow.");
  });

  it("lists all six harnesses, two rows each: what a terminal gets, on which machine, and why", async () => {
    const host = capabilitiesHost();
    const page = await openCapabilities(host);
    expect([...page.querySelectorAll(".capability-table thead th")].map((one) => one.textContent)).toEqual([
      "Harness",
      "Capability",
      "Integration",
      "Machine",
      "Status",
      "Details",
    ]);
    expect(page.querySelectorAll(".capability-table tbody tr")).toHaveLength(12);
    expect([...page.querySelectorAll(".capability-table tbody th")].map((one) => one.textContent)).toEqual([
      "Claude Code",
      "Codex",
      "Pi",
      "Devin",
      "Muse Code",
      "Antigravity",
    ]);
    for (const harness of HARNESSES) {
      for (const kind of KINDS) {
        const cells = [...(rowOf(page, harness, kind)?.querySelectorAll("td") ?? [])].map((one) => one.textContent);
        expect(cells).toEqual([
          kind === "browserUse" ? "Browser Use" : "Computer Use",
          "Native",
          MACHINE,
          "Enabled",
          "The harness's own integration is on. Nothing local and free can prove it works.",
        ]);
      }
    }
    expect(page.querySelector(".capability-relaunch-note")).toBeNull();
    expect(page.querySelector(".capability-relaunch")).toBeNull();
  });

  // What a Verify finds on a host set to ConsensFlow for both: every state, with what the host says of each.
  const verified = (): HarnessCapabilityRow[] => [
    row("claude", "browserUse", { chosen: "consensflow", effectiveIntegration: "consensflow", state: "working", reason: "verified", needsRelaunch: true }),
    row("claude", "computerUse", { chosen: "consensflow", effectiveIntegration: "consensflow", state: "enabled", reason: "launchConfigured" }),
    row("codex", "browserUse", {
      chosen: "consensflow",
      state: "unavailable",
      reason: "nativeCoupled",
      remediation: "Set both to ConsensFlow, or both to Native, for Codex to follow.",
      detectedConflicts: ["plugin:chrome", "mcp:node_repl"],
      needsRelaunch: true,
    }),
    row("codex", "computerUse", { chosen: "consensflow", effectiveIntegration: "consensflow", state: "working", reason: "verified" }),
    row("pi", "browserUse", { chosen: "consensflow", effectiveIntegration: "consensflow", state: "unverified", reason: "surfaceNotProbed" }),
    row("pi", "computerUse", {
      chosen: "consensflow",
      state: "unavailable",
      reason: "personalServerNotDisableable",
      remediation: "Set enabled: false for cua-driver in Pi's mcp.json, or keep Native.",
      detectedConflicts: ["mcp:cua-driver"],
    }),
    row("devin", "browserUse", { chosen: "consensflow", effectiveIntegration: "consensflow", state: "unverified", reason: "surfaceNotProbed" }),
    row("devin", "computerUse", { chosen: "consensflow", effectiveIntegration: "none", state: "unsupported", reason: "noDisplay", machineLabel: "render-01 (linux/x86_64)" }),
    row("muse", "browserUse", { chosen: "consensflow", effectiveIntegration: "none", state: "unsupported", reason: "harnessNotInstalled", remediation: "Install Muse Code on this host to enable this harness." }),
    row("muse", "computerUse", { chosen: "consensflow", effectiveIntegration: "none", state: "unsupported", reason: "harnessNotInstalled" }),
    row("agy", "browserUse", { chosen: "consensflow", effectiveIntegration: "consensflow", state: "working", reason: "verified" }),
    // A reason this window has no words for is shown as the host wrote it.
    row("agy", "computerUse", { chosen: "consensflow", effectiveIntegration: "consensflow", state: "working", reason: "Hook self-test passed." }),
  ];

  it("runs the host's local probes at Verify, and brings all twelve rows and the time up to date", async () => {
    const host = capabilitiesHost({ verified });
    const page = await openCapabilities(host);
    const verify = button(page, "Verify");
    const caption = document.getElementById(verify?.getAttribute("aria-describedby") ?? "");
    expect(caption?.textContent).toBe("Verify checks disposable browser automation, desktop readiness and harness launch surfaces. Local probes only — no model calls, no tab inspection, no OS prompts.");
    expect(page.querySelector(".capability-verified")?.textContent).toContain("Not verified since host start.");
    expect(page.querySelector(".capability-verified time")).toBeNull();
    expect(new Set([...page.querySelectorAll("tbody tr")].map((one) => one.getAttribute("data-state")))).toEqual(new Set(["enabled"]));

    const letGo = host.hold("hostCapabilitiesVerify");
    await press(verify);
    expect(host.sent.at(-1)).toEqual({ op: "hostCapabilitiesVerify" });
    expect(button(page, "Verifying…")?.disabled).toBe(true);
    expect(locked(option(page, "browserUse", "consensflow"))).toBe(true);
    letGo();
    await settle();

    expect(button(page, "Verify")?.disabled).toBe(false);
    expect(page.querySelector(".capability-verified time")?.getAttribute("datetime")).toBe("2026-12-17T12:53:07.000Z");
    expect(page.querySelector(".capability-verified")?.textContent).toContain("Last verified");
    expect(page.querySelector(".capability-verified")?.textContent).not.toContain("Not verified since host start");
    expect(statusOf(page)).toBe("Verified: 1 enabled, 4 working, 2 unverified, 2 unavailable, 3 unsupported.");
    expect(page.querySelectorAll("tbody tr")).toHaveLength(12);
    expect(host.sent.map((one) => one.op)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesVerify"]);
  });

  it("tells the five states apart by word and by mark, and says what each means", async () => {
    const host = capabilitiesHost({ verified });
    const page = await openCapabilities(host);
    await press(button(page, "Verify"));
    const badge = (harness: string, kind: CapabilityKind) => rowOf(page, harness, kind)?.querySelector<HTMLElement>(".capability-state");
    const seen = [
      badge("claude", "computerUse"),
      badge("claude", "browserUse"),
      badge("pi", "browserUse"),
      badge("codex", "browserUse"),
      badge("devin", "computerUse"),
    ];
    expect(seen.map((one) => [one?.dataset.state, one?.textContent])).toEqual([
      ["enabled", "Enabled"],
      ["working", "Working"],
      ["unverified", "Unverified"],
      ["unavailable", "Unavailable"],
      ["unsupported", "Unsupported"],
    ]);
    // Not by colour alone: each state's mark is drawn differently.
    const marks = seen.map((one) => [...(one?.querySelectorAll("path") ?? [])].map((path) => path.getAttribute("d")).join(" "));
    expect(marks.every((mark) => mark !== "")).toBe(true);
    expect(new Set(marks).size).toBe(5);

    const legend = [...page.querySelectorAll(".capability-legend > div")].map((one) => [one.querySelector("dt")?.textContent, one.querySelector("dd")?.textContent]);
    expect(legend).toEqual([
      ["Enabled", "Set for the next terminal. Not probed yet."],
      ["Working", "Verify's local probes passed."],
      ["Unverified", "Set, but nothing local and free can prove it works."],
      ["Unavailable", "Cannot be used as chosen here. What already works is kept."],
      ["Unsupported", "Not possible on this machine, or with this harness."],
    ]);
  });

  it("says what a terminal gets where that is not what was chosen, with the reason, what to do, and what stands in the way", async () => {
    const host = capabilitiesHost({ verified });
    const page = await openCapabilities(host);
    await press(button(page, "Verify"));

    const codex = rowOf(page, "codex", "browserUse");
    expect(codex?.querySelector(".capability-integration")?.textContent).toBe("Native");
    expect(codex?.querySelector(".capability-instead")?.textContent).toBe("ConsensFlow chosen");
    expect(codex?.querySelector(".capability-details > p")?.textContent).toBe("This harness cannot switch off one of its own integrations alone, so it keeps both.");
    expect(codex?.querySelector(".capability-details > p")?.getAttribute("title")).toBe("nativeCoupled");
    expect(codex?.querySelector(".capability-remedy")?.textContent).toBe("What to do: Set both to ConsensFlow, or both to Native, for Codex to follow.");
    expect(codex?.querySelector(".capability-conflicts")?.textContent).toContain("Native conflicts:");
    expect([...(codex?.querySelectorAll(".capability-conflicts code") ?? [])].map((one) => one.textContent)).toEqual(["plugin:chrome", "mcp:node_repl"]);

    // Where it is what was chosen, nothing more is said of it.
    const claude = rowOf(page, "claude", "browserUse");
    expect(claude?.querySelector(".capability-integration")?.textContent).toBe("ConsensFlow");
    expect(claude?.querySelector(".capability-instead")).toBeNull();
    expect(claude?.querySelector(".capability-remedy")).toBeNull();
    expect(claude?.querySelector(".capability-conflicts")).toBeNull();

    // None, on another machine, and a reason of the host's own.
    const devin = rowOf(page, "devin", "computerUse");
    expect(devin?.querySelector(".capability-integration")?.textContent).toBe("None");
    expect(devin?.querySelector(".capability-machine")?.textContent).toBe("render-01 (linux/x86_64)");
    expect(devin?.querySelector(".capability-details > p")?.textContent).toBe("This machine has no display to control.");
    expect(rowOf(page, "muse", "browserUse")?.querySelector(".capability-remedy")?.textContent).toBe("What to do: Install Muse Code on this host to enable this harness.");
    expect(rowOf(page, "agy", "computerUse")?.querySelector(".capability-details > p")?.textContent).toBe("Hook self-test passed.");
  });

  it("marks each row whose terminals must be relaunched, and says so once above the table", async () => {
    const host = capabilitiesHost({ verified });
    const page = await openCapabilities(host);
    await press(button(page, "Verify"));
    const flagged = [...page.querySelectorAll("tbody tr")].filter((one) => one.querySelector(".capability-relaunch")).map((one) => `${one.getAttribute("data-harness")}:${one.getAttribute("data-capability")}`);
    expect(flagged).toEqual(["claude:browserUse", "codex:browserUse"]);
    expect(rowOf(page, "claude", "browserUse")?.querySelector(".capability-relaunch")?.textContent).toBe("Relaunch needed");
    const note = page.querySelector(".capability-relaunch-note");
    expect(note?.getAttribute("role")).toBe("status");
    expect(note?.textContent).toBe(
      "Relaunch needed. Running terminals keep the integration they started with. Relaunch the Claude Code and Codex terminals for the change to reach them.",
    );
  });

  it("says why a Verify was refused, and keeps the table it had", async () => {
    const host = capabilitiesHost({ verified });
    const page = await openCapabilities(host);
    host.refuseNext("hostCapabilitiesVerify", "another Verify is still running");
    await press(button(page, "Verify"));
    expect(alertOf(page)).toBe("Not verified: another Verify is still running");
    expect(page.querySelector(".capability-verified")?.textContent).toContain("Not verified since host start.");
    expect(rowOf(page, "claude", "browserUse")?.getAttribute("data-state")).toBe("enabled");
    expect(button(page, "Verify")?.disabled).toBe(false);
  });

  it("shows why the capabilities could not be read, and reads them again when asked", async () => {
    const host = capabilitiesHost();
    host.refuseNext("hostCapabilitiesGet", "capability settings are not wired on this host yet");
    const page = await openCapabilities(host);
    expect(panel(page)?.textContent).toContain("The capabilities could not be read");
    expect(alertOf(page)).toBe("capability settings are not wired on this host yet");
    expect(panel(page)?.textContent).not.toContain("too old");
    expect(panel(page)?.querySelector("input")).toBeNull();
    expect(button(panel(page) as HTMLElement, "Verify")).toBeUndefined();

    await press(button(page, "Try again"));
    expect(host.sent).toEqual([{ op: "hostCapabilitiesGet" }, { op: "hostCapabilitiesGet" }]);
    expect(alertOf(page)).toBeNull();
    expect(page.querySelectorAll("tbody tr")).toHaveLength(12);
  });

  it("draws no table for a host that names no harness, and still offers the two choices", async () => {
    const host = capabilitiesHost({ rows: () => [] });
    const page = await openCapabilities(host);
    expect(page.querySelector(".capability-table")).toBeNull();
    expect(page.querySelector(".capability-status")?.textContent).toContain("The host reported no harnesses.");
    expect(page.querySelectorAll(".capability-choice")).toHaveLength(2);
    await press(button(page, "Verify"));
    expect(statusOf(page)).toBe("Verified.");
  });

  it("waits, at Close, for a choice that is sent and not answered, then closes", async () => {
    const host = capabilitiesHost();
    let closed = 0;
    const page = await openCapabilities(host, { onClose: () => (closed += 1) });
    const letGo = host.hold("hostCapabilitiesSet");
    await press(option(page, "browserUse", "consensflow"));
    await press(button(page, "Close"));
    expect(closed).toBe(0);
    expect(page.querySelector('.settings-leave[data-saving="true"]')?.textContent).toContain("Saving the capabilities… Settings closes as soon as the host has answered.");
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

describe("Settings → Capabilities: ConsensFlow's browser runtime", () => {
  it("says nothing of a runtime for a host that tells of none", async () => {
    const host = capabilitiesHost({ settings: { browserUse: "consensflow" } });
    const page = await openCapabilities(host);
    expect(runtimeOf(page)).toBeNull();
    expect(page.querySelector(".persistent-browser")).toBeNull();
    await press(option(page, "browserUse", "native"));
    await press(option(page, "browserUse", "consensflow"));
    // Nothing to install is known of: nothing is asked for.
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet", "hostCapabilitiesSet"]);
  });

  it("has the host install the runtime the moment ConsensFlow is picked for Browser Use, says so while it runs, and shows it ready", async () => {
    const host = capabilitiesHost({ runtime: { ...MISSING_RUNTIME, detail: HOST_NOT_INSTALLED } });
    const said: string[] = [];
    const page = await openCapabilities(host, { onSaid: (words) => said.push(words) });
    // Before the pick: what is not there, plainly, and what picking ConsensFlow will do. Nothing to press but Verify.
    expect(runtimeOf(page)?.querySelector("h4")?.textContent).toBe("ConsensFlow browser");
    expect(runtimeState(page)?.textContent).toBe("Not installed");
    expect(runtimeState(page)?.dataset.tone).toBeUndefined();
    expect(factOf(page, "Automation runtime")?.textContent).toContain("Not installed on Local yet. ConsensFlow installs what is needed when you choose ConsensFlow for Browser Use.");
    // The host's "run setup" is this window's to offer: it is not said beside the window's own way to it.
    expect(panel(page)?.textContent).not.toContain("Run setup");
    expect(factOf(page, "Automation runtime")?.textContent).toContain("Pinned to Playwright 1.66.0 · Chromium 1259");
    expect([...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => one.textContent)).toEqual(["Verify"]);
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
    expect(runtimeState(page)?.textContent).toBe("Installing");
    expect(runtimeState(page)?.dataset.state).toBe("provisioning");
    // No longer "not installed yet", as the host said before it was asked.
    expect(runtimeMeans(page)).toBe("Being installed on Local.");
    expect(factOf(page, "Automation runtime")?.querySelector(".capability-progress")?.getAttribute("aria-hidden")).toBe("true");
    // One thing at a time: nothing else is asked of the host meanwhile.
    expect(button(page, "Installing…")?.disabled).toBe(true);
    expect(button(page, "Verify")?.disabled).toBe(true);
    expect([...page.querySelectorAll<HTMLInputElement>(".capability-option input")].every(locked)).toBe(true);
    await press(option(page, "computerUse", "consensflow"));
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet", "hostBrowserProvision"]);

    letGo();
    await settle();
    expect(statusOf(page)).toBe("ConsensFlow browser runtime is ready on Local.");
    expect(status?.dataset.tone).toBeUndefined();
    expect(alertOf(page)).toBeNull();
    expect(runtimeState(page)?.textContent).toBe("Ready");
    expect(runtimeState(page)?.dataset.tone).toBe("ok");
    expect(runtimeMeans(page)).toBe("Installed on Local.");
    expect(factOf(page, "Automation runtime")?.querySelector(".capability-progress")).toBeNull();
    expect(factOf(page, "Disposable sessions")?.querySelector(".capability-runtime-state")?.textContent).toBe("Verified");
    expect([...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => [one.textContent, one.disabled])).toEqual([["Verify", false]]);
    expect(said).toEqual(["Browser Use on Local is now ConsensFlow.", "ConsensFlow browser runtime is ready on Local."]);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet", "hostBrowserProvision"]);
  });

  it("installs nothing where the runtime is ready, and nothing for a pick that is not ConsensFlow for Browser Use", async () => {
    const ready = capabilitiesHost({ runtime: READY_RUNTIME });
    const page = await openCapabilities(ready);
    await press(option(page, "browserUse", "consensflow"));
    expect(statusOf(page)).toBe("Saved. Browser Use on Local is now ConsensFlow.");
    expect(opsOf(ready)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet"]);
    expect([...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => one.textContent)).toEqual(["Verify"]);

    act(() => root?.unmount());
    document.body.replaceChildren();
    // Computer Use needs no browser runtime, and neither does Native.
    const missing = capabilitiesHost({ runtime: MISSING_RUNTIME, settings: { browserUse: "consensflow" } });
    const other = await openCapabilities(missing);
    await press(option(other, "computerUse", "consensflow"));
    await press(option(other, "browserUse", "native"));
    expect(opsOf(missing)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet", "hostCapabilitiesSet"]);
    // Native now: nothing stands in the way, so nothing is offered to press.
    expect(button(other, "Install runtime")).toBeUndefined();
    expect(runtimeState(other)?.dataset.tone).toBeUndefined();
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
    expect(runtimeState(page)?.textContent).toBe(label);
    // Why an install failed is the host's to say. What to do about the rest is the button's: no "run setup" beside it.
    expect(runtimeMeans(page)).toBe(state === "failed" ? "npm exited with code 1" : state === "missingRuntime" ? "Not installed on Local yet." : state === "missingBrowser" ? "Its browser is not installed on Local yet." : "The browser installed on Local is not the revision this runtime is pinned to.");
    // It stands in the way of what was chosen: said in the colour of that.
    expect(runtimeState(page)?.dataset.tone).toBe(state === "failed" ? "danger" : "warn");
    expect([...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => one.textContent)).toEqual([act, "Verify"]);
    expect(button(page, act)?.className).toBe("quiet-button");

    const letGo = host.hold("hostBrowserProvision");
    await press(button(page, act));
    expect(host.sent.at(-1)).toEqual({ op: "hostBrowserProvision" });
    expect(statusOf(page)).toBe(INSTALLING);
    expect(button(page, "Installing…")?.disabled).toBe(true);
    letGo();
    await settle();
    expect(statusOf(page)).toBe("ConsensFlow browser runtime is ready on Local.");
    expect(runtimeState(page)?.textContent).toBe("Ready");
    expect([...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => one.textContent)).toEqual(["Verify"]);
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
    expect(runtimeState(page)?.textContent).toBe(label);
    expect(runtimeState(page)?.dataset.tone).toBe("warn");
    // What to do, in the host's words and on which machine: "this host" is the one named.
    expect(factOf(page, "Automation runtime")?.querySelector(".capability-prerequisite")?.textContent).toBe(`What to do on Linux Box: ${NEEDS_NODE}`);
    // Why, as the host found it: a Node.js that is there and too old is not called missing.
    expect(runtimeMeans(page)).toBe(HOST_NO_NODE);
    expect([...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => one.textContent)).toEqual(["Verify"]);
    // What to do is said in words, not as a command to paste into a terminal.
    expect(panel(page)?.textContent).not.toMatch(/npm (--prefix|install)|playwright-core/);
  });

  it("starts no install while something is to be installed by hand first, whatever else the host says", async () => {
    const host = capabilitiesHost({ runtime: { ...MISSING_RUNTIME, manualPrerequisite: NEEDS_NODE } });
    const page = await openCapabilities(host);
    await press(option(page, "browserUse", "consensflow"));
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet"]);
    expect(button(page, "Install runtime")).toBeUndefined();
    expect(factOf(page, "Automation runtime")?.querySelector(".capability-prerequisite")?.textContent).toBe(`What to do on Local: ${NEEDS_NODE}`);
  });

  it("says each state in its own words where the host sends none", async () => {
    const said: Array<[BrowserRuntimeState, string]> = [
      ["ready", "Installed on Local."],
      ["provisioning", "Being installed on Local."],
      ["missingRuntime", "Not installed on Local yet."],
      ["missingBrowser", "Its browser is not installed on Local yet."],
      ["revisionMismatch", "The browser installed on Local is not the revision this runtime is pinned to."],
      ["failed", "The last install on Local did not finish."],
      ["missingNode", "Node.js is missing or too old on Local."],
      ["missingNpm", "npm is missing on Local."],
    ];
    for (const [state, words] of said) {
      const page = await openCapabilities(capabilitiesHost({ runtime: { ...MISSING_RUNTIME, state, canAutoProvision: false }, settings: { browserUse: "consensflow" } }));
      expect(runtimeMeans(page)).toBe(words);
      act(() => root?.unmount());
      document.body.replaceChildren();
    }
  });

  it("offers nothing to press where the host cannot install the runtime by itself", async () => {
    const host = capabilitiesHost({ runtime: { ...MISSING_RUNTIME, canAutoProvision: false, detail: "This host is reached through a local proxy." } });
    const page = await openCapabilities(host);
    await press(option(page, "browserUse", "consensflow"));
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesSet"]);
    expect([...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => one.textContent)).toEqual(["Verify"]);
    // Why, in the host's own words.
    expect(runtimeMeans(page)).toBe("This host is reached through a local proxy.");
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
    expect(runtimeState(page)?.textContent).toBe("Install failed");
    expect(runtimeState(page)?.dataset.tone).toBe("danger");
    expect(runtimeMeans(page)).toBe("getaddrinfo ENOTFOUND registry.npmjs.org");
    expect(button(page, "Verify")?.disabled).toBe(false);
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
    expect(runtimeMeans(page)).toBe(HOST_INSTALLING);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet", "hostBrowserProvision", "hostCapabilitiesGet"]);

    // Read again until it has ended: ready, with no failure left said.
    host.become({ ...READY_RUNTIME, disposableVerified: true });
    await act(async () => void vi.advanceTimersByTime(3000));
    await settle();
    expect(runtimeState(page)?.textContent).toBe("Ready");
    expect(alertOf(page)).toBeNull();
    expect(opsOf(host)).not.toContain("hostCapabilitiesSet");

    // Lost, and ended meanwhile: it is ready, and said so.
    act(() => root?.unmount());
    document.body.replaceChildren();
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
    const page = await mount(<CapabilitiesSection bridge={bridge} supported hostLabel="Local" />);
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
    const page = await mount(<CapabilitiesSection bridge={bridge} supported hostLabel="Local" onSaid={(words) => said.push(words)} />);
    await press(button(page, "Install runtime"));
    expect(page.querySelector('[role="alert"]')?.textContent).toBe("Not installed: the browser runtime on Local is not ready.");
    expect(runtimeState(page)?.textContent).toBe("Install failed");
    expect(runtimeMeans(page)).toBe("The self-test could not launch the browser.");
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
    expect(runtimeState(page)?.textContent).toBe("Installing");
    expect(runtimeMeans(page)).toBe(HOST_INSTALLING);
    expect(factOf(page, "Automation runtime")?.querySelector(".capability-progress")).not.toBeNull();
    // Nothing to press for it, and no Verify to run against a half-installed runtime.
    expect([...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => [one.textContent, one.disabled])).toEqual([["Verify", true]]);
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
    expect(runtimeState(page)?.textContent).toBe("Ready");
    expect(status?.textContent).not.toBe(INSTALLING);
    expect(button(page, "Verify")?.disabled).toBe(false);

    // Ended: the host is not read again for it.
    await act(async () => void vi.advanceTimersByTime(30_000));
    await settle();
    expect(opsOf(host).slice(3)).toEqual(["hostCapabilitiesGet", "hostCapabilitiesGet"]);
    expect(opsOf(host)).not.toContain("hostBrowserProvision");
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

describe("Settings → Capabilities: what Verify checks, and the browser signed-in sessions run in", () => {
  it("keeps apart the disposable sessions Verify checks and the signed-in browser it does not", async () => {
    const host = capabilitiesHost({ runtime: READY_RUNTIME, settings: { browserUse: "consensflow" } });
    const page = await openCapabilities(host);
    expect([...page.querySelectorAll(".capability-runtime-facts dt")].map((one) => one.textContent)).toEqual(["Automation runtime", "Disposable sessions", "Signed-in browsing"]);

    // What Verify is for, said where it is pressed.
    const caption = document.getElementById(button(page, "Verify")?.getAttribute("aria-describedby") ?? "");
    expect(caption?.textContent).toBe("Verify checks disposable browser automation, desktop readiness and harness launch surfaces. Local probes only — no model calls, no tab inspection, no OS prompts.");
    const disposable = factOf(page, "Disposable sessions");
    expect(disposable?.textContent).toBe("Not verified Isolated browsers ConsensFlow starts and throws away. Checked by Verify.");
    expect(disposable?.querySelector<HTMLElement>(".capability-runtime-state")?.dataset.tone).toBeUndefined();

    // The vendor's own browser, by name, in ConsensFlow's profile and never the owner's; and not what Verify checks.
    const vendor = "Signed-in sessions use Google Chrome, a vendor-signed browser. It runs in ConsensFlow's isolated profile, never your personal profiles.";
    expect(signedIn(page)?.dataset.kind).toBe("vendorSigned");
    expect(signedIn(page)?.dataset.tone).toBeUndefined();
    expect(signedIn(page)?.textContent).toBe(vendor);
    expect(factOf(page, "Signed-in browsing")?.querySelector(".capability-runtime-note")?.textContent).toBe(
      "Not checked by Verify: signed-in browsing relies on this browser and on Local's OS credential storage (Keychain / secret service).",
    );

    // A Verify brings the disposable line up to date, and leaves the signed-in one as it was.
    await press(button(page, "Verify"));
    expect(disposable?.querySelector<HTMLElement>(".capability-runtime-state")?.textContent).toBe("Verified");
    expect(disposable?.querySelector<HTMLElement>(".capability-runtime-state")?.dataset.tone).toBe("ok");
    expect(signedIn(page)?.textContent).toBe(vendor);
    // Still two choices and one Verify: no engine or browser to pick.
    expect(panel(page)?.querySelectorAll("select, textarea")).toHaveLength(0);
    expect(panel(page)?.querySelectorAll("input")).toHaveLength(4);
    expect([...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => one.textContent)).toEqual(["Verify"]);
    expect(page.querySelectorAll(".capability-facts > li")).toHaveLength(4);
  });

  it("warns, in the host's words, where signed-in sessions run in Chrome for Testing: trusted content only", async () => {
    const host = capabilitiesHost({ runtime: { ...READY_RUNTIME, persistentBrowserKind: "cftTrustedOnly", persistentBrowserLabel: "Chrome for Testing", persistentBrowserNotice: CFT_NOTICE } });
    const page = await openCapabilities(host);
    expect(signedIn(page)?.dataset.kind).toBe("cftTrustedOnly");
    expect(signedIn(page)?.dataset.tone).toBe("warn");
    expect(signedIn(page)?.textContent).toBe(`Chrome for Testing: trusted content only. ${CFT_NOTICE}`);
    // A warning by its mark as well as its colour, and none of the vendor's mark.
    const mark = (at: ParentNode | null | undefined) => [...(at?.querySelectorAll("svg path") ?? [])].map((one) => one.getAttribute("d")).join(" ");
    expect(mark(signedIn(page))).not.toBe("");
    // Said, not announced as a failure: nothing went wrong, and the footer's alert stays for what does.
    expect(alertOf(page)).toBeNull();
    expect(signedIn(page)?.getAttribute("role")).toBeNull();
    expect(factOf(page, "Signed-in browsing")?.textContent).not.toContain("personal profiles");
    // The automation runtime is ready all the same: the two are told apart.
    expect(runtimeState(page)?.textContent).toBe("Ready");

    act(() => root?.unmount());
    document.body.replaceChildren();
    const vendor = await openCapabilities(capabilitiesHost({ runtime: READY_RUNTIME }));
    expect(mark(signedIn(vendor))).not.toBe("");
    expect(mark(signedIn(vendor))).not.toBe(mark(signedIn(page)));
  });

  it("says the limits of Chrome for Testing itself where the host sends no words for them", async () => {
    const host = capabilitiesHost({ runtime: { ...UNNAMED_RUNTIME, persistentBrowserKind: "cftTrustedOnly" } });
    const page = await openCapabilities(host, { hostLabel: "Linux Box", isRemote: true });
    expect(signedIn(page)?.dataset.tone).toBe("warn");
    expect(signedIn(page)?.textContent).toBe(
      "Chrome for Testing: trusted content only. It gets no vendor auto-updates. Install a signed production browser (Chrome, Edge or Brave) on Linux Box for general real-account browsing.",
    );
  });

  it("says of the vendor's browser what the host says of it, once: the profile is ConsensFlow's own", async () => {
    const host = capabilitiesHost({ runtime: { ...READY_RUNTIME, persistentBrowserNotice: VENDOR_NOTICE } });
    const page = await openCapabilities(host);
    expect(signedIn(page)?.dataset.tone).toBeUndefined();
    expect(signedIn(page)?.textContent).toBe(`Signed-in sessions use Google Chrome, a vendor-signed browser. ${VENDOR_NOTICE}`);
    expect(factOf(page, "Signed-in browsing")?.textContent?.match(/personal/g)).toHaveLength(1);
  });

  it("warns where the host has no browser for signed-in sessions", async () => {
    const none = capabilitiesHost({ runtime: { ...UNNAMED_RUNTIME, persistentBrowserKind: "unavailable" } });
    const page = await openCapabilities(none);
    expect(signedIn(page)?.dataset.kind).toBe("unavailable");
    expect(signedIn(page)?.dataset.tone).toBe("warn");
    expect(signedIn(page)?.textContent).toBe("No browser for signed-in sessions on Local.");

    act(() => root?.unmount());
    document.body.replaceChildren();
    const why = "No Chrome, Edge or Brave was found, and Chrome for Testing is not installed.";
    const told = await openCapabilities(capabilitiesHost({ runtime: { ...UNNAMED_RUNTIME, persistentBrowserKind: "unavailable", persistentBrowserNotice: why } }));
    expect(signedIn(told)?.textContent).toBe(`No browser for signed-in sessions on Local. ${why}`);
  });

  it("says what is installed where that is not what the runtime is pinned to", async () => {
    const host = capabilitiesHost({
      runtime: { ...MISSING_RUNTIME, state: "revisionMismatch", installedPlaywrightVersion: "1.64.0", installedChromiumRevision: "1240" },
      settings: { browserUse: "consensflow" },
    });
    const page = await openCapabilities(host);
    expect(factOf(page, "Automation runtime")?.querySelector(".capability-runtime-pinned")?.textContent).toBe("Pinned to Playwright 1.66.0 (1.64.0 installed) · Chromium 1259 (1240 installed)");
    expect(factOf(page, "Automation runtime")?.textContent).toContain("The browser installed on Local is not the revision this runtime is pinned to.");
  });
});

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
const desktopOf = (page: ParentNode) => [...page.querySelectorAll<HTMLElement>(".capability-runtime")].find((one) => one.querySelector("h4")?.textContent === "ConsensFlow desktop") ?? null;
/** One line of the desktop's summary, by what it is headed. */
const desktopFact = (page: ParentNode, heading: string) => {
  const card = desktopOf(page);
  return card ? factOf(card, heading) : null;
};
const pillsOf = (fact: ParentNode | null) => [...(fact?.querySelectorAll<HTMLElement>(".capability-runtime-state") ?? [])].map((one) => [one.textContent, one.getAttribute("data-tone")]);

describe("Settings → Capabilities: ConsensFlow's desktop control", () => {
  it("says nothing of a desktop for a host that tells of none", async () => {
    const host = capabilitiesHost({ settings: { computerUse: "consensflow" }, runtime: READY_RUNTIME });
    const page = await openCapabilities(host);
    expect(desktopOf(page)).toBeNull();
    expect(page.querySelectorAll(".capability-runtime")).toHaveLength(1);
  });

  it("stands right under the browser's, with the session, the engine and what it can do", async () => {
    const host = capabilitiesHost({ settings: { computerUse: "consensflow" }, runtime: READY_RUNTIME, computer: MAC_READY });
    const page = await openCapabilities(host);
    const cards = [...page.querySelectorAll(".capability-runtime")];
    expect(cards.map((one) => one.querySelector("h4")?.textContent)).toEqual(["ConsensFlow browser", "ConsensFlow desktop"]);
    expect(cards[0]?.nextElementSibling).toBe(cards[1]);
    expect(pillsOf(desktopFact(page, "Session"))).toEqual([["Interactive", "ok"]]);
    expect(desktopFact(page, "Session")?.textContent).toContain("Interactive macOS (Aqua)");
    const engine = desktopFact(page, "Desktop engine");
    expect(pillsOf(engine)).toEqual([["Ready", "ok"]]);
    expect(engine?.textContent).toContain("cf-desktop 1.4.1");
    expect(engine?.querySelector(".capability-runtime-pinned")?.textContent).toBe("Semantic control supported · Input supported · Screen images not supported · Evidence: probe-only");
    // Nothing is wrong, so nothing is to be done.
    expect(engine?.querySelector(".capability-prerequisite")).toBeNull();
    expect(engine?.querySelector(".capability-runtime-means")).toBeNull();
  });

  it("keeps the two macOS permissions apart: semantic control is ready with Accessibility alone", async () => {
    const host = capabilitiesHost({ settings: { computerUse: "consensflow" }, computer: MAC_READY });
    const page = await openCapabilities(host);
    const permissions = desktopFact(page, "Permissions");
    // Screen Recording is optional: not granted is said, and is never a warning.
    expect(pillsOf(permissions)).toEqual([
      ["Granted", "ok"],
      ["Not granted (optional)", null],
    ]);
    const lines = [...(permissions?.querySelectorAll("p") ?? [])].map((one) => one.textContent);
    expect(lines[0]).toBe("Granted Accessibility: reading and pressing controls by what they are (semantic control).");
    expect(lines[1]).toBe("Not granted (optional) Screen Recording: only for reading the screen as an image.");
    expect(lines).toContain("Semantic Accessibility control works without Screen Recording.");
    expect(lines).toContain("macOS grants these to ConsensFlow.app, the app responsible for ConsensFlow's host on Local.");
    expect(permissions?.querySelector("code")?.textContent).toBe("ConsensFlow.app");
    expect(pillsOf(desktopFact(page, "Desktop engine"))).toEqual([["Ready", "ok"]]);
  });

  it("says nothing of working without Screen Recording where both are granted, or where Accessibility is not", async () => {
    const both = await openCapabilities(capabilitiesHost({ computer: { ...MAC_READY, screenRecordingGranted: true, imageSupported: true } }));
    expect(pillsOf(desktopFact(both, "Permissions"))).toEqual([
      ["Granted", "ok"],
      ["Granted", "ok"],
    ]);
    expect(desktopOf(both)?.textContent).not.toContain("works without Screen Recording");
    expect(desktopFact(both, "Desktop engine")?.textContent).toContain("Screen images supported");
    act(() => root?.unmount());
    const neither = await openCapabilities(capabilitiesHost({ computer: { ...MAC_DENIED, screenRecordingGranted: false } }));
    expect(desktopOf(neither)?.textContent).not.toContain("works without Screen Recording");
  });

  it("where Accessibility is not granted: unavailable, with the host's reason, what to do on this host, and the app to grant it to", async () => {
    const host = capabilitiesHost({ settings: { computerUse: "consensflow" }, computer: MAC_DENIED });
    const page = await openCapabilities(host, { hostLabel: "Build Mac", isRemote: true });
    const engine = desktopFact(page, "Desktop engine");
    expect(pillsOf(engine)).toEqual([["Unavailable", "warn"]]);
    expect(engine?.querySelector(".capability-runtime-means")?.textContent).toBe("Accessibility is not granted to ConsensFlow.app.");
    expect(engine?.querySelector(".capability-prerequisite")?.textContent).toBe(
      "What to do on Build Mac: Open System Settings → Privacy & Security → Accessibility and switch on ConsensFlow.app.",
    );
    expect(engine?.querySelector(".capability-runtime-pinned")?.textContent).toContain("Semantic control not supported · Input not supported");
    const permissions = desktopFact(page, "Permissions");
    expect(pillsOf(permissions)).toEqual([
      ["Not granted", "warn"],
      ["Not granted (optional)", null],
    ]);
    expect(permissions?.textContent).toContain("macOS grants these to ConsensFlow.app, the app responsible for ConsensFlow's host on Build Mac.");
  });

  it("warns of what is missing only while Computer Use is ConsensFlow: on Native nothing stands in the way", async () => {
    const host = capabilitiesHost({ computer: MAC_DENIED });
    const page = await openCapabilities(host);
    expect(pillsOf(desktopFact(page, "Desktop engine"))).toEqual([["Unavailable", null]]);
    expect(pillsOf(desktopFact(page, "Permissions"))[0]).toEqual(["Not granted", null]);
    await press(option(page, "computerUse", "consensflow"));
    expect(pillsOf(desktopFact(page, "Desktop engine"))).toEqual([["Unavailable", "warn"]]);
    expect(pillsOf(desktopFact(page, "Permissions"))[0]).toEqual(["Not granted", "warn"]);
  });

  it("is honest about Windows Session 0: no desktop, unavailable, and what to do about it", async () => {
    const host = capabilitiesHost({ settings: { computerUse: "consensflow" }, facts: { hostPlatform: "windows/x86_64", isHeadless: true }, computer: SESSION_0 });
    const page = await openCapabilities(host, { hostLabel: "Windows Box", isRemote: true });
    expect(pillsOf(desktopFact(page, "Session"))).toEqual([["No desktop", "warn"]]);
    expect(desktopFact(page, "Session")?.textContent).toContain("Windows Session 0 (no desktop)");
    const engine = desktopFact(page, "Desktop engine");
    expect(pillsOf(engine)).toEqual([["Unavailable", "warn"]]);
    expect(engine?.textContent).toContain("The host runs in Session 0, which has no interactive desktop.");
    expect(engine?.querySelector(".capability-prerequisite")?.textContent).toBe(
      "What to do on Windows Box: Run the ConsensFlow host in your signed-in session (User mode) instead of at boot.",
    );
    // Windows has no such permissions to tell of: none are shown.
    expect(desktopFact(page, "Permissions")).toBeNull();
    expect(desktopOf(page)?.textContent).not.toContain("Ready");
  });

  it("never calls an engine ready in a session with no desktop, whatever else the host says of it", async () => {
    const host = capabilitiesHost({ settings: { computerUse: "consensflow" }, computer: { ...MAC_READY, sessionClass: "macos-headless" } });
    const page = await openCapabilities(host);
    expect(desktopFact(page, "Session")?.textContent).toContain("Headless macOS (no GUI session)");
    expect(pillsOf(desktopFact(page, "Desktop engine"))).toEqual([["Unavailable", "warn"]]);
  });

  it("never calls an engine ready beside an Accessibility that is not granted, whatever the engine says it supports", async () => {
    const host = capabilitiesHost({ settings: { computerUse: "consensflow" }, computer: { ...MAC_READY, accessibilityGranted: false } });
    const page = await openCapabilities(host);
    expect(pillsOf(desktopFact(page, "Desktop engine"))).toEqual([["Unavailable", "warn"]]);
    expect(pillsOf(desktopFact(page, "Permissions"))[0]).toEqual(["Not granted", "warn"]);
    // Off macOS there is no such permission to have: its absence stands in no one's way.
    act(() => root?.unmount());
    const { accessibilityGranted: _a, screenRecordingGranted: _s, responsibleApp: _r, ...plain } = MAC_READY;
    const windows = await openCapabilities(capabilitiesHost({ settings: { computerUse: "consensflow" }, computer: { ...plain, sessionClass: "windows-interactive" } }));
    expect(pillsOf(desktopFact(windows, "Desktop engine"))).toEqual([["Ready", "ok"]]);
    expect(desktopFact(windows, "Permissions")).toBeNull();
  });

  it("says not installed of a host built without an engine, in the host's words, and names no engine", async () => {
    const host = capabilitiesHost({ settings: { computerUse: "consensflow" }, computer: NO_ENGINE });
    const page = await openCapabilities(host);
    const engine = desktopFact(page, "Desktop engine");
    expect(pillsOf(engine)).toEqual([["Not installed", "warn"]]);
    expect(engine?.querySelector("p")?.textContent?.trim()).toBe("Not installed");
    expect(engine?.textContent).toContain("ConsensFlow Computer Use engine adapter is not installed in this build yet.");
    expect(engine?.querySelector(".capability-prerequisite")?.textContent).toBe("What to do on Local: Use Native Computer Use or wait for the Computer Use adapter.");
    // An engine that is installed and cannot be used is unavailable, not missing.
    act(() => root?.unmount());
    const broken = await openCapabilities(capabilitiesHost({ computer: { ...NO_ENGINE, engineName: "cf-desktop" } }));
    expect(pillsOf(desktopFact(broken, "Desktop engine"))).toEqual([["Unavailable", null]]);
  });

  it("says when a relaunch is needed, and of which app", async () => {
    const host = capabilitiesHost({ settings: { computerUse: "consensflow" }, computer: { ...MAC_READY, relaunchRequired: true } });
    const page = await openCapabilities(host);
    const notes = [...(desktopFact(page, "Desktop engine")?.querySelectorAll(".capability-prerequisite") ?? [])].map((one) => one.textContent);
    expect(notes).toEqual(["Relaunch needed. Quit and reopen ConsensFlow.app on Local for the change to take effect."]);
    act(() => root?.unmount());
    const { responsibleApp: _, ...unnamed } = MAC_READY;
    const other = await openCapabilities(capabilitiesHost({ computer: { ...unnamed, relaunchRequired: true } }));
    expect(desktopFact(other, "Desktop engine")?.querySelector(".capability-prerequisite")?.textContent).toBe(
      "Relaunch needed. Quit and reopen ConsensFlow on Local for the change to take effect.",
    );
  });

  it.each([
    ["macos-aqua", "Interactive macOS (Aqua)", "Interactive"],
    ["macos-headless", "Headless macOS (no GUI session)", "No desktop"],
    ["windows-interactive", "Interactive Windows session", "Interactive"],
    ["windows-session-0", "Windows Session 0 (no desktop)", "No desktop"],
    ["linux-x11", "Interactive Linux (X11)", "Interactive"],
    ["linux-wayland", "Interactive Linux (Wayland)", "Interactive"],
    ["linux-headless", "Headless Linux (no display)", "No desktop"],
  ])("says the session %s in plain words", async (sessionClass, words, mark) => {
    const page = await openCapabilities(capabilitiesHost({ computer: { ...MAC_READY, sessionClass } }));
    const session = desktopFact(page, "Session");
    expect(session?.textContent?.trim()).toBe(`${mark} ${words}`);
  });

  it("shows a session it has no words for as the host wrote it", async () => {
    // What the host writes for an OS it does not know: `<os>-unknown`.
    const page = await openCapabilities(capabilitiesHost({ computer: { ...MAC_READY, sessionClass: "freebsd-unknown" } }));
    expect(desktopFact(page, "Session")?.textContent?.trim()).toBe("freebsd-unknown");
    expect(pillsOf(desktopFact(page, "Session"))).toEqual([]);
  });

  it("is no third choice: still two choices, no engine to pick, and nothing to press in it", async () => {
    const host = capabilitiesHost({ settings: { computerUse: "consensflow" }, runtime: READY_RUNTIME, computer: MAC_DENIED });
    const page = await openCapabilities(host);
    expect([...page.querySelectorAll(".capability-choice legend")].map((one) => one.textContent)).toEqual(["Browser Use", "Computer Use"]);
    for (const choice of page.querySelectorAll(".capability-choice")) {
      expect([...choice.querySelectorAll(".capability-option")].map((one) => one.textContent)).toEqual(["Native", "ConsensFlow"]);
    }
    expect(panel(page)?.querySelectorAll("select, textarea")).toHaveLength(0);
    expect(panel(page)?.querySelectorAll("input")).toHaveLength(4);
    expect(panel(page)?.querySelectorAll('input:not([type="radio"])')).toHaveLength(0);
    expect([...(panel(page)?.querySelectorAll("button") ?? [])].map((one) => one.textContent)).toEqual(["Verify"]);
    // Read-only: it shows what a probe found, and asks the OS for nothing.
    expect(desktopOf(page)?.querySelectorAll("button, input, select, a")).toHaveLength(0);
    expect(opsOf(host)).toEqual(["hostCapabilitiesGet"]);
  });

  it("is brought up to date by Verify, whose caption says it probes the desktop too and prompts for nothing", async () => {
    let granted = false;
    const host = capabilitiesHost({ settings: { computerUse: "consensflow" }, computer: MAC_DENIED });
    const request = host.bridge.request;
    // The person grants Accessibility in System Settings; the next probe finds it.
    host.bridge.request = async (req) => {
      const answer = await request(req);
      return granted && answer.kind === "hostCapabilities" ? { ...answer, view: { ...answer.view, computerRuntime: MAC_READY } } : answer;
    };
    const page = await openCapabilities(host);
    expect(pillsOf(desktopFact(page, "Desktop engine"))).toEqual([["Unavailable", "warn"]]);
    expect(page.querySelector(".capability-verified > span")?.textContent).toBe(
      "Verify checks disposable browser automation, desktop readiness and harness launch surfaces. Local probes only — no model calls, no tab inspection, no OS prompts.",
    );
    granted = true;
    await press(button(page, "Verify"));
    expect(pillsOf(desktopFact(page, "Desktop engine"))).toEqual([["Ready", "ok"]]);
    expect(desktopOf(page)?.querySelector(".capability-prerequisite")).toBeNull();
  });
});

describe("the preview's made-up host", () => {
  it("keeps the choices it is given, installs its browser runtime when asked, and names the browser signed-in sessions run in", async () => {
    vi.useFakeTimers();
    const link = fixtureLink();
    const viewOf = async (request: HostRequest) => {
      const answer = await link.request(request);
      if (answer.kind !== "hostCapabilities") throw new Error(`answered ${answer.kind}`);
      return answer.view;
    };
    expect((await viewOf({ op: "hostCapabilitiesGet" })).settings).toEqual({ browserUse: "native", computerUse: "native", revision: 0 });
    const saved = await viewOf({ op: "hostCapabilitiesSet", browser_use: "consensflow" });
    expect(saved.settings).toEqual({ browserUse: "consensflow", computerUse: "native", revision: 1 });
    // Not installed, and the host's to install: what picking ConsensFlow in the preview starts.
    expect(saved.browserRuntime).toMatchObject({ state: "missingRuntime", canAutoProvision: true, detail: HOST_NOT_INSTALLED, persistentBrowserKind: "vendorSigned", persistentBrowserLabel: "Google Chrome", persistentBrowserNotice: VENDOR_NOTICE, disposableVerified: false });

    const installing = viewOf({ op: "hostBrowserProvision" });
    await vi.advanceTimersByTimeAsync(FIXTURE_PROVISION_MS);
    const installed = await installing;
    expect(installed.settings.browserUse).toBe("consensflow");
    expect(installed.browserRuntime).toMatchObject({ state: "ready", canAutoProvision: false, installedPlaywrightVersion: "1.66.0", installedChromiumRevision: "1259", disposableVerified: true });
    expect(installed.browserRuntime?.detail).toBeUndefined();
    expect((await viewOf({ op: "hostCapabilitiesVerify" })).verifiedAtMs).toBeTypeOf("number");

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
    const page = await mount(<CapabilitiesSection bridge={link} supported hostLabel="Local" />);
    expect(pillsOf(desktopFact(page, "Desktop engine"))).toEqual([["Ready", "ok"]]);
    expect(desktopOf(page)?.textContent).toContain("Semantic Accessibility control works without Screen Recording.");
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
  it("asks a host that does not know capability settings nothing", async () => {
    const host = capabilitiesHost();
    const page = await mount(<CapabilitiesSection bridge={host.bridge} supported={false} hostLabel="Old Box" />);
    expect(page.textContent).toContain("This host is too old for capability settings");
    // No way to the machine's settings was given: none is offered.
    expect(page.querySelector("button")).toBeNull();
    expect(host.sent).toEqual([]);
  });

  it("tells whoever drew it of the capabilities each time the host answers with them", async () => {
    const host = capabilitiesHost({ computer: MAC_READY });
    const told: Array<[computerUse: string, revision: number, desktop: boolean]> = [];
    const page = await mount(
      <CapabilitiesSection bridge={host.bridge} supported hostLabel="Local" onCapabilitiesView={(view) => told.push([view.settings.computerUse, view.settings.revision, view.computerRuntime !== undefined])} />,
    );
    // Read, saved, verified: each as the host then holds it.
    expect(told).toEqual([["native", 0, true]]);
    await press(option(page, "computerUse", "consensflow"));
    expect(told.at(-1)).toEqual(["consensflow", 1, true]);
    await press(button(page, "Verify"));
    expect(told).toHaveLength(3);
    // Not of a save the host refused: it holds what it held.
    host.refuseNext("hostCapabilitiesSet", "the settings file is read-only");
    await press(option(page, "computerUse", "native"));
    expect(told).toHaveLength(3);
  });

  it("tells whoever drew it of each save: sent, refused, or over", async () => {
    const host = capabilitiesHost();
    const states: string[] = [];
    const page = await mount(<CapabilitiesSection bridge={host.bridge} supported hostLabel="Local" onSaveState={(state) => states.push(state)} />);
    await press(option(page, "browserUse", "consensflow"));
    expect(states).toEqual(["saving", "idle"]);
    host.refuseNext("hostCapabilitiesSet", "no");
    await press(option(page, "browserUse", "native"));
    expect(states).toEqual(["saving", "idle", "saving", "refused"]);
    // A Verify is no save: closing does not wait for it.
    await press(button(page, "Verify"));
    expect(states).toEqual(["saving", "idle", "saving", "refused"]);
  });

  it("tells whoever drew it that a save is over before the install it starts, and nothing of the install", async () => {
    const host = capabilitiesHost({ runtime: MISSING_RUNTIME });
    const states: string[] = [];
    const page = await mount(<CapabilitiesSection bridge={host.bridge} supported hostLabel="Local" onSaveState={(state) => states.push(state)} />);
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
