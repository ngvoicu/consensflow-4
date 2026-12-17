// @vitest-environment jsdom
// Settings → Capabilities (BCU-07): two choices for a host, Browser Use and Computer Use, each
// Native or ConsensFlow, saved the moment one is picked; under them the host's table of what
// each of the six harnesses gets, and one Verify. Not drawn, and the host not asked, before the
// section is first shown, and never on a host too old for it.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { CapabilityKind } from "../bindings/CapabilityKind";
import type { HarnessCapabilityRow } from "../bindings/HarnessCapabilityRow";
import type { HostCapabilitiesView } from "../bindings/HostCapabilitiesView";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { Bridge } from "../host/bridge";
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

type CapabilitiesRequest = Extract<HostRequest, { op: "hostCapabilitiesGet" | "hostCapabilitiesSet" | "hostCapabilitiesVerify" }>;

/**
 * A host that keeps the two choices as the real one does (a save changes the one it names and
 * counts a revision) and answers each of its three requests with the whole view. `rows` says
 * what its table holds for the choices it has; `verified` is what a Verify finds. It can be
 * slow to answer (`hold`) and refuse (`refuseNext`).
 */
function capabilitiesHost(
  opts: {
    rows?: (settings: HostCapabilitiesView["settings"]) => HarnessCapabilityRow[];
    verified?: (settings: HostCapabilitiesView["settings"]) => HarnessCapabilityRow[];
    facts?: Partial<Pick<HostCapabilitiesView, "hostPlatform" | "isHeadless" | "authBrowserSupported">>;
  } = {},
) {
  const sent: CapabilitiesRequest[] = [];
  let settings: HostCapabilitiesView["settings"] = { browserUse: "native", computerUse: "native", revision: 0 };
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
  });
  const request = async (req: HostRequest): Promise<HostResponse> => {
    if (req.op === "board") {
      // What the other two sections read.
      if (req.call.call === "globalRulesGet") {
        return { kind: "board", reply: { reply: "globalRules", settings: { rules: { all: "", roles: [] }, blockMaxBytes: 2500 } } };
      }
      return { kind: "ok" };
    }
    if (req.op !== "hostCapabilitiesGet" && req.op !== "hostCapabilitiesSet" && req.op !== "hostCapabilitiesVerify") {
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
    expect(caption?.textContent).toBe("Local probes only — no model calls, no tab inspection.");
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

describe("CapabilitiesSection, by itself", () => {
  it("asks a host that does not know capability settings nothing", async () => {
    const host = capabilitiesHost();
    const page = await mount(<CapabilitiesSection bridge={host.bridge} supported={false} hostLabel="Old Box" />);
    expect(page.textContent).toContain("This host is too old for capability settings");
    // No way to the machine's settings was given: none is offered.
    expect(page.querySelector("button")).toBeNull();
    expect(host.sent).toEqual([]);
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
});
