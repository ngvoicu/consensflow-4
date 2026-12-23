// @vitest-environment jsdom
// Quota thresholds UI (quota-thresholds Criteria 2, 6, 7, 8, 9):
// narrow vertical QuotaRail beside ProjectsSidebar, % used ring semantics,
// hover/focus/click/keyboard accessible popover, Settings → Quota tab,
// live host synchronization across local/remote switches, and SlotWait::QuotaThreshold.

import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardView } from "../bindings/BoardView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { QuotaCapabilityView } from "../bindings/QuotaCapabilityView";
import type { QuotaSourceView } from "../bindings/QuotaSourceView";
import type { QuotaStatusView } from "../bindings/QuotaStatusView";
import type { TaskView } from "../bindings/TaskView";
import type { Bridge } from "../host/bridge";
import type { HostIdentityInfo, Link, LinkState } from "../host/link";
import type { MachineProfile, MachinesApi, MachinesState } from "../host/machines";
import { App } from "./App";
import { AppSettingsDialog } from "./dialogs/AppSettingsDialog";
import { QuotaSection } from "./dialogs/QuotaSection";
import { PASSIVE_CHECK_TOOLTIP, QuotaRail, RING_CIRCUMFERENCE, ringStrokeDashoffset, thresholdTickLine } from "./QuotaRail";
import { TaskDrawer } from "./TaskDrawer";
import { useQuotaStatus } from "./useQuotaStatus";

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

const NOW = new Date(2026, 11, 20, 15, 0, 0).getTime();

const SIX_CAPABILITIES: QuotaCapabilityView[] = [
  {
    harness: "codex",
    displayName: "Codex",
    support: "activePoll",
    source: "codex app-server account/read + account/rateLimits/read",
    accountModes: "ChatGPT only. API key and signed out are unknown.",
    windows: "Primary and secondary per limit ID",
    freshnessRule: "Refresh after reset or expiry. Failed polls are unknown.",
  },
  {
    harness: "agy",
    displayName: "Antigravity",
    support: "activePoll",
    source: "agy usage --json",
    accountModes: "Successful quota groups only. API key errors are unknown.",
    windows: "Enabled Gemini and Claude/GPT buckets (5-hour and weekly)",
    freshnessRule: "Refresh after reset or expiry. Failed polls are unknown.",
  },
  {
    harness: "claude",
    displayName: "Claude Code",
    support: "passiveLive",
    source: "Claude Code statusLine rate_limits",
    accountModes: "Subscription windows only. API keys are unknown.",
    windows: "5 hours and 7 days",
    freshnessRule: "Live status line after API response. Unknown before first sample.",
  },
  {
    harness: "pi",
    displayName: "Pi",
    support: "unsupported",
    source: "No verified quota reader",
    accountModes: "Unknown for all modes",
    windows: "None",
    freshnessRule: "Always unknown",
  },
  {
    harness: "devin",
    displayName: "Devin",
    support: "unsupported",
    source: "No verified quota reader",
    accountModes: "Unknown for all modes",
    windows: "None",
    freshnessRule: "Always unknown",
  },
  {
    harness: "muse",
    displayName: "Muse Code",
    support: "unsupported",
    source: "No verified quota reader",
    accountModes: "Unknown for all modes",
    windows: "None",
    freshnessRule: "Always unknown",
  },
];

function makeSource(over: Partial<QuotaSourceView> = {}): QuotaSourceView {
  return {
    scopeKey: "codex:sub:work",
    harness: "codex",
    provider: "codex",
    label: "Codex",
    profileLabel: "Work",
    billingMode: "subscription",
    support: "activePoll",
    status: "measured",
    freshness: "fresh",
    usedPct: 64,
    windows: [
      { id: "5h", label: "5-hour", usedPct: 64, resetsAtMs: NOW + 2 * 3_600_000, windowMinutes: 300 },
      { id: "7d", label: "Weekly", usedPct: 42, resetsAtMs: NOW + 48 * 3_600_000, windowMinutes: 10080 },
    ],
    nextResetMs: NOW + 2 * 3_600_000,
    observedAtMs: NOW - 60_000,
    threshold: { scopeKey: over.scopeKey ?? "codex:sub:work", enabled: false, thresholdPct: 80 },
    atThreshold: false,
    canRefresh: true,
    ...over,
  };
}

function makeStatus(sources: QuotaSourceView[], updatedAtMs = NOW): QuotaStatusView {
  return {
    sources,
    capabilities: SIX_CAPABILITIES,
    updatedAtMs,
  };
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

const QUOTA_HOST = hostWith("fs-browse", "global-rules", "host-capabilities", "quota-thresholds");
const OLD_HOST = hostWith("fs-browse", "global-rules", "host-capabilities");

let root: Root | null = null;

async function mount(element: ReactElement): Promise<HTMLElement> {
  const page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
  await act(async () => {
    root?.render(element);
  });
  await act(async () => {
    await Promise.resolve();
  });
  return page;
}

async function settle(): Promise<void> {
  await act(async () => {
    await new Promise((done) => setTimeout(done, 0));
  });
}

function setInputValue(input: HTMLInputElement, value: string): void {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  vi.restoreAllMocks();
  vi.useRealTimers();
  localStorage.clear();
});

describe("QuotaRail indicators, % used math, and non-color cues", () => {
  it("renders one icon+ring per verified source including separate profiles, with zero persistent text labels on the rail", async () => {
    const sources: QuotaSourceView[] = [
      makeSource({ scopeKey: "codex:personal", provider: "codex", label: "Codex", profileLabel: "Personal", usedPct: 35 }),
      makeSource({ scopeKey: "codex:work", provider: "codex", label: "Codex", profileLabel: "Work", usedPct: 82, threshold: { scopeKey: "codex:work", enabled: true, thresholdPct: 80 }, atThreshold: true }),
      (() => {
        const s = makeSource({ scopeKey: "agy:gemini", harness: "agy", provider: "gemini", label: "Antigravity · Gemini", billingMode: "unknown", usedPct: 48, windows: [{ id: "gemini-5h", label: "5-hour", usedPct: 48 }] });
        delete s.profileLabel;
        return s;
      })(),
      (() => {
        const s = makeSource({ scopeKey: "agy:3p", harness: "agy", provider: "agy-3p", label: "Antigravity · Claude/GPT", billingMode: "unknown", usedPct: 79, windows: [{ id: "3p-5h", label: "5-hour", usedPct: 79 }] });
        delete s.profileLabel;
        return s;
      })(),
      makeSource({
        scopeKey: "claude:sub:1",
        harness: "claude",
        provider: "claude",
        label: "Claude Code",
        status: "unknown",
        freshness: "unknown",
        support: "passiveLive",
        canRefresh: false,
        windows: [],
        threshold: { scopeKey: "claude:sub:1", enabled: false, thresholdPct: 90 },
      }),
    ];
    delete sources[4]!.usedPct;
    delete sources[4]!.observedAtMs;
    delete sources[4]!.profileLabel;

    const page = await mount(
      <QuotaRail
        sources={sources}
        refreshingScopes={new Set()}
        onRefresh={async () => ({ ok: true })}
        onConfigure={() => undefined}
      />,
    );

    const rail = page.querySelector<HTMLElement>(".quota-rail");
    expect(rail).not.toBeNull();
    // Quiet rail: no persistent visible text labels when no popover is open.
    expect(rail?.textContent?.trim()).toBe("");

    const triggers = [...page.querySelectorAll<HTMLButtonElement>(".quota-trigger")];
    expect(triggers).toHaveLength(5);
    expect(triggers.map((btn) => btn.dataset.scope)).toEqual([
      "codex:personal",
      "codex:work",
      "agy:gemini",
      "agy:3p",
      "claude:sub:1",
    ]);

    // Separate profiles stay distinct in accessible labels.
    expect(triggers[0]?.getAttribute("aria-label")).toBe("Codex (Personal): 35% used");
    expect(triggers[1]?.getAttribute("aria-label")).toBe("Codex (Work): 82% used, paused at 80% threshold");
    expect(triggers[2]?.getAttribute("aria-label")).toBe("Antigravity · Gemini: 48% used");
    expect(triggers[3]?.getAttribute("aria-label")).toBe("Antigravity · Claude/GPT: 79% used");
    // Unknown never fabricates 0% used.
    expect(triggers[4]?.getAttribute("aria-label")).toBe("Claude Code: Unknown");
    expect(triggers[4]?.getAttribute("aria-label")).not.toMatch(/0%/);

    // SVG stroke-dashoffset math matches % used convention clockwise from 12 o'clock.
    const arc0 = triggers[0]?.querySelector<SVGCircleElement>(".quota-ring-arc");
    expect(Number(arc0?.getAttribute("stroke-dasharray"))).toBeCloseTo(RING_CIRCUMFERENCE, 4);
    expect(Number(arc0?.getAttribute("stroke-dashoffset"))).toBeCloseTo(ringStrokeDashoffset(35), 4);

    // Threshold tick rendered only on sources with enabled threshold.
    expect(triggers[0]?.querySelector(".quota-ring-tick")).toBeNull();
    const tick1 = triggers[1]?.querySelector<SVGLineElement>(".quota-ring-tick");
    expect(tick1?.getAttribute("data-threshold-pct")).toBe("80");
    const expectedTick = thresholdTickLine(80);
    expect(Number(tick1?.getAttribute("x1"))).toBeCloseTo(expectedTick.x1, 2);
    expect(Number(tick1?.getAttribute("y2"))).toBeCloseTo(expectedTick.y2, 2);

    // Non-color pause cue present on atThreshold source.
    expect(triggers[1]?.querySelector('[data-cue="at-threshold"]')).not.toBeNull();
    expect(triggers[0]?.querySelector('[data-cue="at-threshold"]')).toBeNull();

    // Unknown source renders neutral unfilled grey ring with zero progress arc.
    expect(triggers[4]?.querySelector(".quota-ring-unknown")).not.toBeNull();
    expect(triggers[4]?.querySelector(".quota-ring-arc")).toBeNull();
  });

  it("renders stale readings with a dashed partial arc and non-color stale cue, never pretending to be fresh", async () => {
    const stale = makeSource({
      scopeKey: "codex:stale",
      usedPct: 55,
      freshness: "stale",
      detail: "Last poll timed out; showing previous sample.",
    });
    const page = await mount(
      <QuotaRail
        sources={[stale]}
        refreshingScopes={new Set()}
        onRefresh={async () => ({ ok: true })}
        onConfigure={() => undefined}
      />,
    );
    const trigger = page.querySelector<HTMLButtonElement>(".quota-trigger")!;
    expect(trigger.getAttribute("aria-label")).toBe("Codex (Work): 55% used, stale");
    expect(trigger.querySelector('.quota-ring-arc[data-stale="true"]')?.tagName.toLowerCase()).toBe("path");
    expect(trigger.querySelector('[data-cue="stale"]')).not.toBeNull();

    await act(async () => trigger.click());
    const popover = page.querySelector<HTMLElement>(".quota-popover")!;
    expect(popover.textContent).toContain("55% used");
    expect(popover.textContent).toContain("Stale");
    expect(popover.textContent).toContain("Stale · last updated");
    expect(popover.textContent).toContain("Last poll timed out; showing previous sample.");
  });

  it("supports hover, focus, click, ArrowUp/ArrowDown/Home/End, Escape, outside click, and conditional Refresh", async () => {
    const onRefresh = vi.fn(async () => ({ ok: true }));
    const onConfigure = vi.fn();
    const codex = makeSource({
      scopeKey: "codex:1",
      label: "Codex",
      profileLabel: "Work",
      usedPct: 74,
      canRefresh: true,
      threshold: { scopeKey: "codex:1", enabled: true, thresholdPct: 80 },
    });
    const claude = makeSource({
      scopeKey: "claude:1",
      harness: "claude",
      provider: "claude",
      label: "Claude Code",
      billingMode: "subscription",
      support: "passiveLive",
      status: "unknown",
      freshness: "unknown",
      windows: [],
      canRefresh: false,
      threshold: { scopeKey: "claude:1", enabled: false, thresholdPct: 90 },
    });
    delete claude.usedPct;
    delete claude.profileLabel;
    delete claude.observedAtMs;

    const page = await mount(
      <QuotaRail
        sources={[codex, claude]}
        refreshingScopes={new Set()}
        onRefresh={onRefresh}
        onConfigure={onConfigure}
      />,
    );

    const [codexBtn, claudeBtn] = [...page.querySelectorAll<HTMLButtonElement>(".quota-trigger")];
    expect(codexBtn).toBeTruthy();
    expect(claudeBtn).toBeTruthy();

    // Hover opens popover with % used, windows, reset clock time, freshness, threshold, Refresh & Configure.
    await act(async () => {
      codexBtn!.closest(".quota-rail-item")!.dispatchEvent(new MouseEvent("mouseover", { bubbles: true }));
    });
    let pop = page.querySelector<HTMLElement>(".quota-popover");
    expect(pop).not.toBeNull();
    expect(pop?.textContent).toContain("Codex");
    expect(pop?.textContent).toContain("Work");
    expect(pop?.textContent).toContain("Subscription");
    expect(pop?.textContent).toContain("74% used");
    expect(pop?.textContent).toContain("5-hour");
    expect(pop?.textContent).toContain("Weekly");
    expect(pop?.textContent).toContain("Resets");
    expect(pop?.textContent).toContain("Reserve threshold: 80% used");
    expect(pop?.querySelector(".quota-refresh-btn")).not.toBeNull();

    // Clicking Refresh invokes onRefresh with the scopeKey.
    await act(async () => {
      pop?.querySelector<HTMLButtonElement>(".quota-refresh-btn")?.click();
    });
    expect(onRefresh).toHaveBeenCalledWith("codex:1");

    // Keyboard focus + ArrowDown navigates to passive Claude; no Refresh button rendered when canRefresh === false.
    await act(async () => {
      codexBtn!.focus();
    });
    expect(document.activeElement).toBe(codexBtn);
    await act(async () => {
      codexBtn!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    });
    expect(document.activeElement).toBe(claudeBtn);
    pop = page.querySelector<HTMLElement>(".quota-popover");
    expect(pop?.textContent).toContain("Claude Code");
    expect(pop?.textContent).toContain("Unknown");
    expect(pop?.textContent).not.toContain("0% used");
    expect(pop?.textContent).toContain("No reading yet");
    expect(pop?.textContent).toContain("Reserve threshold: Off");
    expect(pop?.querySelector(".quota-refresh-btn")).toBeNull();

    // ArrowUp wraps back to Codex; End goes to last; Home goes to first.
    await act(async () => {
      claudeBtn!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
    });
    expect(document.activeElement).toBe(codexBtn);
    await act(async () => {
      codexBtn!.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true }));
    });
    expect(document.activeElement).toBe(claudeBtn);
    await act(async () => {
      claudeBtn!.dispatchEvent(new KeyboardEvent("keydown", { key: "Home", bubbles: true }));
    });
    expect(document.activeElement).toBe(codexBtn);

    // Escape closes the open popover cleanly.
    await act(async () => {
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    });
    expect(page.querySelector(".quota-popover")).toBeNull();

    // Click pins popover open, Configure… closes it and triggers callback, re-clicking toggles closed.
    await act(async () => {
      codexBtn!.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
      codexBtn!.click();
    });
    expect(page.querySelector(".quota-popover")).not.toBeNull();
    await act(async () => {
      codexBtn!.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
      codexBtn!.click();
    });
    expect(page.querySelector(".quota-popover")).toBeNull();

    await act(async () => {
      codexBtn!.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
      codexBtn!.click();
    });
    await act(async () => {
      page.querySelector<HTMLButtonElement>(".quota-configure-btn")?.click();
    });
    expect(onConfigure).toHaveBeenCalledWith("codex:1");
    expect(page.querySelector(".quota-popover")).toBeNull();
  });

  it("defines dark, light, narrow-viewport, and forced-colors theme rules in quota.css", () => {
    const sheet = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "../styles/quota.css"), "utf8");
    expect(sheet).toContain("@media (prefers-color-scheme: light)");
    expect(sheet).toContain('[data-theme="light"]');
    expect(sheet).toContain("@media (max-width: 760px)");
    expect(sheet).toContain("@media (forced-colors: active)");
    expect(sheet).toContain(".quota-cue-limit");
    expect(sheet).toContain(".quota-cue-stale");
    expect(sheet).toContain("stroke-dasharray: 3 2.5;");
  });
});

describe("QuotaSection & AppSettingsDialog Quota tab", () => {
  function quotaHost(initial: QuotaStatusView) {
    let view = structuredClone(initial);
    const requests: HostRequest[] = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        requests.push(req);
        if (req.op === "quotaStatusGet") {
          return { kind: "quotaStatus", view: structuredClone(view) };
        }
        if (req.op === "quotaThresholdSet") {
          view = {
            ...view,
            updatedAtMs: view.updatedAtMs + 1,
            sources: view.sources.map((src) => {
              if (src.scopeKey !== req.scope_key) return src;
              const atThreshold =
                req.enabled && src.status === "measured" && typeof src.usedPct === "number" && src.usedPct >= req.threshold_pct;
              return {
                ...src,
                threshold: { scopeKey: src.scopeKey, enabled: req.enabled, thresholdPct: req.threshold_pct },
                atThreshold,
              };
            }),
          };
          return { kind: "quotaStatus", view: structuredClone(view) };
        }
        if (req.op === "quotaRefresh") {
          return { kind: "quotaStatus", view: structuredClone(view) };
        }
        if (req.op === "board" && req.call.call === "globalRulesGet") {
          return { kind: "board", reply: { reply: "globalRules", settings: { rules: { all: "", roles: [] }, blockMaxBytes: 2500 } } };
        }
        return { kind: "ok" };
      },
    };
    return { bridge, requests, current: () => view };
  }

  it("starts disabled by default, verifies 80% and 90% boundaries, validates 1..99 without echoing input, and renders 6-harness matrix", async () => {
    const codex79 = makeSource({ scopeKey: "codex:below", label: "Codex Below", usedPct: 79, threshold: { scopeKey: "codex:below", enabled: false, thresholdPct: 80 } });
    const codex80 = makeSource({ scopeKey: "codex:at", label: "Codex At", usedPct: 80, threshold: { scopeKey: "codex:at", enabled: false, thresholdPct: 80 } });
    const codex81 = makeSource({ scopeKey: "codex:above", label: "Codex Above", usedPct: 81, threshold: { scopeKey: "codex:above", enabled: false, thresholdPct: 80 } });
    const claude89 = makeSource({
      scopeKey: "claude:below",
      harness: "claude",
      provider: "claude",
      label: "Claude Below",
      support: "passiveLive",
      canRefresh: false,
      usedPct: 89,
      threshold: { scopeKey: "claude:below", enabled: false, thresholdPct: 90 },
    });
    const claude90 = makeSource({
      scopeKey: "claude:at",
      harness: "claude",
      provider: "claude",
      label: "Claude At",
      support: "passiveLive",
      canRefresh: false,
      usedPct: 90,
      threshold: { scopeKey: "claude:at", enabled: false, thresholdPct: 90 },
    });
    const claude91 = makeSource({
      scopeKey: "claude:above",
      harness: "claude",
      provider: "claude",
      label: "Claude Above",
      support: "passiveLive",
      canRefresh: false,
      usedPct: 91,
      threshold: { scopeKey: "claude:above", enabled: false, thresholdPct: 90 },
    });
    const apiKeyCodex = makeSource({
      scopeKey: "codex:apikey",
      label: "Codex API",
      billingMode: "api-key",
      status: "unsupported",
      freshness: "unknown",
      windows: [],
      canRefresh: false,
    });
    delete apiKeyCodex.usedPct;

    const host = quotaHost(makeStatus([codex79, codex80, codex81, claude89, claude90, claude91, apiKeyCodex]));
    const page = await mount(
      <QuotaSection bridge={host.bridge} supported connected hostLabel="Local" />,
    );
    await settle();

    // All 6 harnesses appear in the read-only capability matrix.
    const matrixRows = [...page.querySelectorAll<HTMLTableRowElement>(".quota-matrix tbody tr")];
    expect(matrixRows.map((row) => row.dataset.harness)).toEqual(["codex", "agy", "claude", "pi", "devin", "muse"]);
    expect(page.querySelector(".quota-matrix")?.textContent).toContain("Antigravity");
    expect(page.querySelector(".quota-matrix")?.textContent).toContain("Muse Code");

    // API-key / unsupported source renders no threshold form and explains why.
    const apiCard = page.querySelector<HTMLElement>('.quota-source-card[data-scope="codex:apikey"]')!;
    expect(apiCard.querySelector("form")).toBeNull();
    expect(apiCard.textContent).toContain("API key billing");

    // Thresholds start disabled by default.
    const cardOf = (scope: string) => page.querySelector<HTMLElement>(`.quota-source-card[data-scope="${scope}"]`)!;
    const toggleOf = (scope: string) => cardOf(scope).querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    const pctOf = (scope: string) => cardOf(scope).querySelector<HTMLInputElement>('input[type="number"]')!;
    const saveOf = (scope: string) => cardOf(scope).querySelector<HTMLButtonElement>('button[type="submit"]')!;

    for (const scope of ["codex:below", "codex:at", "codex:above", "claude:below", "claude:at", "claude:above"]) {
      expect(toggleOf(scope).checked).toBe(false);
    }

    // Invalid inputs (0, 100, non-numeric) are rejected locally without echoing raw input.
    await act(async () => {
      toggleOf("codex:below").click();
      setInputValue(pctOf("codex:below"), "0");
    });
    await act(async () => {
      saveOf("codex:below").click();
    });
    expect(cardOf("codex:below").querySelector('[role="alert"]')?.textContent).toBe("Enter a whole number between 1 and 99.");
    expect(host.requests.filter((r) => r.op === "quotaThresholdSet")).toHaveLength(0);

    await act(async () => {
      setInputValue(pctOf("codex:below"), "100");
    });
    await act(async () => {
      saveOf("codex:below").click();
    });
    expect(cardOf("codex:below").querySelector('[role="alert"]')?.textContent).toBe("Enter a whole number between 1 and 99.");
    expect(cardOf("codex:below").querySelector('[role="alert"]')?.textContent).not.toContain("100");
    expect(host.requests.filter((r) => r.op === "quotaThresholdSet")).toHaveLength(0);

    // Enable at 80% for below (79%), at (80%), and above (81%) — boundary matches at/above 80%.
    await act(async () => {
      setInputValue(pctOf("codex:below"), "80");
    });
    await act(async () => saveOf("codex:below").click());
    await settle();
    expect(cardOf("codex:below").dataset.atThreshold).toBeUndefined();

    await act(async () => toggleOf("codex:at").click());
    await act(async () => saveOf("codex:at").click());
    await settle();
    expect(cardOf("codex:at").dataset.atThreshold).toBe("true");

    await act(async () => toggleOf("codex:above").click());
    await act(async () => saveOf("codex:above").click());
    await settle();
    expect(cardOf("codex:above").dataset.atThreshold).toBe("true");

    // Enable at 90% for Claude below (89%), at (90%), above (91%) — boundary matches at/above 90%.
    for (const [scope, expectedAt] of [
      ["claude:below", undefined],
      ["claude:at", "true"],
      ["claude:above", "true"],
    ] as const) {
      await act(async () => toggleOf(scope).click());
      await act(async () => saveOf(scope).click());
      await settle();
      expect(cardOf(scope).dataset.atThreshold).toBe(expectedAt);
    }

    expect(host.requests.filter((r) => r.op === "quotaThresholdSet")).toEqual([
      { op: "quotaThresholdSet", scope_key: "codex:below", enabled: true, threshold_pct: 80 },
      { op: "quotaThresholdSet", scope_key: "codex:at", enabled: true, threshold_pct: 80 },
      { op: "quotaThresholdSet", scope_key: "codex:above", enabled: true, threshold_pct: 80 },
      { op: "quotaThresholdSet", scope_key: "claude:below", enabled: true, threshold_pct: 90 },
      { op: "quotaThresholdSet", scope_key: "claude:at", enabled: true, threshold_pct: 90 },
      { op: "quotaThresholdSet", scope_key: "claude:above", enabled: true, threshold_pct: 90 },
    ]);
  });

  it("disables Quota tab gracefully on hosts without quota-thresholds capability", async () => {
    const requests: HostRequest[] = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req) => {
        requests.push(req);
        return { kind: "ok" };
      },
    };
    const page = await mount(
      <AppSettingsDialog
        bridge={bridge}
        hostLabel="Legacy Host"
        isRemote
        host={OLD_HOST}
        initialSection="quota"
        onClose={() => undefined}
      />,
    );
    await settle();
    expect(page.querySelector("#settings-tab-quota")?.getAttribute("aria-selected")).toBe("true");
    expect(page.querySelector("#settings-panel-quota")?.textContent).toContain("This host is too old for quota thresholds");
    expect(page.querySelector("#settings-panel-quota input")).toBeNull();
    expect(requests.filter((r) => r.op === "quotaStatusGet")).toHaveLength(0);
  });
});

describe("App live sync, host switching, sidebar layout, and TaskDrawer SlotWait", () => {
  const remoteMachine: MachineProfile = {
    id: "remote1",
    label: "Remote Box",
    sshTarget: "dev@remote1",
    runMode: "user",
    lastHostId: "h-remote",
    lastOs: "linux",
    lastArch: "x86_64",
    lastSeenMs: NOW,
  };

  function machinesMock(onSwitch: (id: string) => void): MachinesApi {
    let state: MachinesState = {
      activeMachineId: "local",
      connectionGen: 1,
      appVersion: "4.0.0-alpha.42",
      minProtocol: 28,
      maxProtocol: 28,
      machines: [remoteMachine],
    };
    return {
      list: async () => state,
      select: async (id: string) => {
        onSwitch(id);
        state = { ...state, activeMachineId: id, connectionGen: state.connectionGen + 1 };
        return state;
      },
    } as MachinesApi;
  }

  it("hides QuotaRail when host lacks capability or sources are empty, updates live via quotaChanged, and clears stale state on machine switch", async () => {
    let active = "local";
    const listeners = new Set<(event: HostEvent) => void>();
    const stateListeners = new Set<() => void>();
    let linkState: LinkState = { kind: "connected", hostVersion: "4.0.0-alpha.42", since: 1, host: QUOTA_HOST };

    const localStatus = makeStatus([makeSource({ scopeKey: "codex:local", label: "Codex Local", usedPct: 45 })]);
    const remoteStatus = makeStatus([makeSource({ scopeKey: "claude:remote", harness: "claude", provider: "claude", label: "Claude Remote", usedPct: 92, atThreshold: true, threshold: { scopeKey: "claude:remote", enabled: true, thresholdPct: 90 }, canRefresh: false })]);

    const link: Link = {
      state: () => linkState,
      onState: (fn) => {
        stateListeners.add(fn);
        return () => stateListeners.delete(fn);
      },
      onEvent: (fn) => {
        listeners.add(fn);
        return () => listeners.delete(fn);
      },
      request: async (req): Promise<HostResponse> => {
        if (req.op === "quotaStatusGet") {
          return { kind: "quotaStatus", view: active === "local" ? localStatus : remoteStatus };
        }
        if (req.op === "board" && req.call.call === "projectList") {
          return { kind: "board", reply: { reply: "projects", projects: [] } };
        }
        return { kind: "ok" };
      },
    };

    const page = await mount(
      <App
        link={link}
        machines={machinesMock((id) => {
          active = id;
          linkState = {
            kind: "connected",
            hostVersion: "4.0.0-alpha.42",
            since: linkState.kind === "connected" ? linkState.since + 1 : 2,
            host: id === "local" ? QUOTA_HOST : { ...QUOTA_HOST, hostId: "h-remote" },
          };
          for (const fn of stateListeners) fn();
        })}
      />,
    );
    await settle();

    // Rail renders beside ProjectsSidebar with local source.
    expect(page.querySelector(".shell")?.getAttribute("data-quota-rail")).toBe("shown");
    expect(page.querySelector('.quota-trigger[data-scope="codex:local"]')?.getAttribute("aria-label")).toContain("45% used");

    // Live quotaChanged push updates ring immediately.
    const pushed = makeStatus([makeSource({ scopeKey: "codex:local", label: "Codex Local", usedPct: 84, atThreshold: true, threshold: { scopeKey: "codex:local", enabled: true, thresholdPct: 80 } })], NOW + 5000);
    await act(async () => {
      for (const fn of listeners) fn({ event: "quotaChanged", view: pushed });
    });
    expect(page.querySelector('.quota-trigger[data-scope="codex:local"]')?.getAttribute("aria-label")).toContain("84% used");

    // Configure… opens Settings → Quota directly from popover.
    await act(async () => {
      const btn = page.querySelector<HTMLButtonElement>('.quota-trigger[data-scope="codex:local"]')!;
      btn.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
      btn.click();
    });
    await act(async () => {
      page.querySelector<HTMLButtonElement>(".quota-configure-btn")?.click();
    });
    await settle();
    expect(page.querySelector("dialog.app-settings")).not.toBeNull();
    expect(page.querySelector("#settings-tab-quota")?.getAttribute("aria-selected")).toBe("true");
    expect(page.querySelector('.quota-source-card[data-scope="codex:local"]')?.getAttribute("data-highlighted")).toBe("true");

    // Close settings, then switch to remote machine — stale local source disappears and remote source loads.
    await act(async () => {
      const closeBtn = [...page.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent?.trim() === "Close");
      closeBtn?.click();
    });
    await act(async () => {
      page.querySelector<HTMLButtonElement>(".machine-trigger")?.click();
    });
    await act(async () => {
      const opt = [...page.querySelectorAll<HTMLButtonElement>(".machine-option")].find((b) => b.textContent?.includes("Remote Box"));
      opt?.click();
    });
    await settle();
    expect(page.querySelector('.quota-trigger[data-scope="codex:local"]')).toBeNull();
    expect(page.querySelector('.quota-trigger[data-scope="claude:remote"]')?.getAttribute("aria-label")).toContain("92% used");

    // Empty sources hides the rail completely.
    await act(async () => {
      for (const fn of listeners) fn({ event: "quotaChanged", view: makeStatus([], NOW + 10_000) });
    });
    expect(page.querySelector(".quota-rail")).toBeNull();
    expect(page.querySelector(".shell")?.getAttribute("data-quota-rail")).toBeNull();
  });

  it("hides QuotaRail completely when connected to a host lacking quota-thresholds capability", async () => {
    const requests: HostRequest[] = [];
    const oldState: LinkState = { kind: "connected", hostVersion: "4.0.0-alpha.41", since: 1, host: OLD_HOST };
    const link: Link = {
      state: () => oldState,
      onState: () => () => undefined,
      onEvent: () => () => undefined,
      request: async (req) => {
        requests.push(req);
        if (req.op === "board" && req.call.call === "projectList") {
          return { kind: "board", reply: { reply: "projects", projects: [] } };
        }
        return { kind: "ok" };
      },
    };
    const page = await mount(<App link={link} />);
    await settle();
    expect(page.querySelector(".quota-rail")).toBeNull();
    expect(page.querySelector(".shell")?.getAttribute("data-quota-rail")).toBeNull();
    expect(requests.filter((r) => r.op === "quotaStatusGet")).toHaveLength(0);
  });

  it("renders SlotWait::QuotaThreshold cleanly inside TaskDrawer", async () => {
    const member: MemberView = {
      name: "fe2",
      role: "worker",
      harness: "codex",
      model: "gpt-5",
      effort: null,
      modelName: null,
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
      tier: "standard",
      terminals: [],
      off: "ready",
    };
    const waitingTask: TaskView = {
      id: "T-99",
      title: "Queued work",
      brief: "Waits on quota threshold",
      state: "lined",
      assignee: null,
      result: null,
      changedAtMs: NOW,
      routed: { role: "frontend", tier: "standard", asked: null },
      slotWait: { reason: "quotaThreshold", member: "fe2" },
    };
    const board: BoardView = {
      project: { slug: "p", name: "p", dir: "/p", description: null, paused: false },
      members: [member],
      tasks: [waitingTask],
      unreadForYou: 0,
      defaultTeamDiffering: [],
      change: 1,
    };
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async () => ({ kind: "board", reply: { reply: "logPage", messages: [], has_more: false } }),
    };

    const page = await mount(
      <TaskDrawer bridge={bridge} board={board} task={waitingTask} onClose={() => undefined} onChanged={() => undefined} />,
    );
    await settle();
    expect(page.querySelector(".drawer-meta .card-resting")?.textContent).toBe("Paused at quota threshold (fe2)");
  });
});

describe("T-2051 review regressions (placeholder scope, monotonic snapshots, keyboard focus)", () => {
  it("disables threshold controls for placeholder *:unknown scopes while keeping verified claude:sub:default configurable", async () => {
    const codexPlaceholder = makeSource({
      scopeKey: "codex:unknown",
      harness: "codex",
      provider: "codex",
      label: "Codex",
      billingMode: "unknown",
      support: "activePoll",
      status: "unknown",
      freshness: "unknown",
      windows: [],
      canRefresh: true,
      threshold: { scopeKey: "codex:unknown", enabled: false, thresholdPct: 80 },
    });
    delete codexPlaceholder.usedPct;
    delete codexPlaceholder.profileLabel;
    delete codexPlaceholder.observedAtMs;

    const claudeDefault = makeSource({
      scopeKey: "claude:sub:default",
      harness: "claude",
      provider: "claude",
      label: "Claude Code",
      billingMode: "subscription",
      support: "passiveLive",
      status: "unknown",
      freshness: "unknown",
      windows: [],
      canRefresh: false,
      threshold: { scopeKey: "claude:sub:default", enabled: false, thresholdPct: 90 },
    });
    delete claudeDefault.usedPct;
    delete claudeDefault.profileLabel;
    delete claudeDefault.observedAtMs;

    const requests: HostRequest[] = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: async (req): Promise<HostResponse> => {
        requests.push(req);
        if (req.op === "quotaStatusGet") {
          return { kind: "quotaStatus", view: makeStatus([codexPlaceholder, claudeDefault]) };
        }
        if (req.op === "quotaThresholdSet") {
          return {
            kind: "quotaStatus",
            view: makeStatus([
              codexPlaceholder,
              { ...claudeDefault, threshold: { scopeKey: claudeDefault.scopeKey, enabled: req.enabled, thresholdPct: req.threshold_pct } },
            ], NOW + 1),
          };
        }
        return { kind: "ok" };
      },
    };

    const page = await mount(<QuotaSection bridge={bridge} supported connected hostLabel="Local" />);
    await settle();

    // Placeholder scope codex:unknown has no editable threshold form and explains why.
    const placeholderCard = page.querySelector<HTMLElement>('.quota-source-card[data-scope="codex:unknown"]')!;
    expect(placeholderCard.querySelector("form")).toBeNull();
    expect(placeholderCard.textContent).toContain("Waiting for a verified subscription account");

    // Verified claude:sub:default remains configurable even while status === "unknown".
    const claudeCard = page.querySelector<HTMLElement>('.quota-source-card[data-scope="claude:sub:default"]')!;
    expect(claudeCard.querySelector("form")).not.toBeNull();
    const toggle = claudeCard.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    const save = claudeCard.querySelector<HTMLButtonElement>('button[type="submit"]')!;
    expect(toggle.checked).toBe(false);
    await act(async () => toggle.click());
    await act(async () => save.click());
    await settle();
    expect(requests.filter((r) => r.op === "quotaThresholdSet")).toEqual([
      { op: "quotaThresholdSet", scope_key: "claude:sub:default", enabled: true, threshold_pct: 90 },
    ]);
  });

  it("r1 keyboard can reach Configure for first of two sources by tabbing after Enter and restores focus on Shift+Tab / Escape", async () => {
    const page = await mount(
      <QuotaRail
        sources={[makeSource({ scopeKey: "a", label: "One" }), makeSource({ scopeKey: "b", label: "Two" })]}
        refreshingScopes={new Set()}
        onRefresh={async () => ({ ok: true })}
        onConfigure={() => undefined}
      />,
    );
    const a = page.querySelector<HTMLButtonElement>(".quota-trigger")!;
    await act(async () => a.focus());
    await act(async () => a.click());
    expect(page.querySelector(".quota-popover-title")?.textContent).toBe("One");
    const tabbables = Array.from(
      page.querySelectorAll<HTMLButtonElement>("button:not([disabled]):not([tabindex='-1'])"),
    );
    const at = tabbables.indexOf(document.activeElement as HTMLButtonElement);
    if (!document.activeElement?.classList.contains("quota-configure-btn")) {
      await act(async () => tabbables[at + 1]!.focus());
    }
    expect(document.activeElement?.classList.contains("quota-configure-btn")).toBe(true);
    expect(page.querySelector(".quota-popover-title")?.textContent).toBe("One");

    // Shift+Tab from the first popover button returns focus cleanly to trigger a (not trigger b).
    await act(async () => {
      document.activeElement?.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Tab", shiftKey: true, bubbles: true, cancelable: true }),
      );
    });
    expect(document.activeElement).toBe(a);
    expect(page.querySelector(".quota-popover-title")?.textContent).toBe("One");

    // Re-activating focuses Configure…, and Escape closes the popover and restores focus to a without reopening.
    await act(async () => a.click());
    expect(document.activeElement?.classList.contains("quota-configure-btn")).toBe(true);
    await act(async () => {
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    });
    expect(page.querySelector(".quota-popover")).toBeNull();
    expect(document.activeElement).toBe(a);
  });

  it("r1 out-of-order refresh and setThreshold responses cannot overwrite a newer quotaChanged push", async () => {
    let resolveRefresh!: (value: HostResponse) => void;
    let resolveSave!: (value: HostResponse) => void;
    let push!: (event: HostEvent) => void;
    const bridge = {
      onEvent(cb: typeof push) {
        push = cb;
        return () => undefined;
      },
      request(req: HostRequest): Promise<HostResponse> {
        if (req.op === "quotaStatusGet") {
          return Promise.resolve({ kind: "quotaStatus", view: makeStatus([makeSource({ usedPct: 10 })], 1) });
        }
        if (req.op === "quotaRefresh") {
          return new Promise<HostResponse>((done) => {
            resolveRefresh = done;
          });
        }
        if (req.op === "quotaThresholdSet") {
          return new Promise<HostResponse>((done) => {
            resolveSave = done;
          });
        }
        return Promise.resolve({ kind: "ok" });
      },
    } as Bridge;

    function Meter() {
      const quota = useQuotaStatus({ bridge, supported: true, since: 1, scope: "host" });
      return (
        <div>
          <span data-testid="pct">{quota.status?.sources[0]?.usedPct}</span>
          <button type="button" data-action="refresh" onClick={() => void quota.refresh()}>
            Refresh
          </button>
          <button
            type="button"
            data-action="save"
            onClick={() => void quota.setThreshold("codex:sub:work", true, 80)}
          >
            Save
          </button>
        </div>
      );
    }

    const page = await mount(<Meter />);
    const pct = () => page.querySelector('[data-testid="pct"]')?.textContent;
    expect(pct()).toBe("10");

    // Start refresh and save requests, then receive a newer live quotaChanged push at t=3 (91%).
    await act(async () => page.querySelector<HTMLButtonElement>('[data-action="refresh"]')!.click());
    await act(async () => page.querySelector<HTMLButtonElement>('[data-action="save"]')!.click());
    await act(async () => push({ event: "quotaChanged", view: makeStatus([makeSource({ usedPct: 91 })], 3) }));
    expect(pct()).toBe("91");

    // Stale refresh (t=2, 21%) and stale setThreshold (t=2, 33%) must NOT overwrite 91%.
    await act(async () => resolveRefresh({ kind: "quotaStatus", view: makeStatus([makeSource({ usedPct: 21 })], 2) }));
    expect(pct()).toBe("91");
    await act(async () => resolveSave({ kind: "quotaStatus", view: makeStatus([makeSource({ usedPct: 33 })], 2) }));
    expect(pct()).toBe("91");
  });

  it("r3 ignores a stale save in the actual settings form", async () => {
    let push!: (event: HostEvent) => void;
    let save!: (answer: HostResponse) => void;
    const onSaid = vi.fn();
    const source = (pct: number) =>
      makeSource({ threshold: { scopeKey: "codex:sub:work", enabled: true, thresholdPct: pct } });
    const bridge = {
      onEvent(cb: typeof push) {
        push = cb;
        return () => undefined;
      },
      request(req: HostRequest) {
        return req.op === "quotaStatusGet"
          ? Promise.resolve({ kind: "quotaStatus", view: makeStatus([source(80)], 1) })
          : new Promise<HostResponse>((done) => {
              save = done;
            });
      },
    } as Bridge;

    const page = await mount(<QuotaSection bridge={bridge} supported connected hostLabel="Local" onSaid={onSaid} />);
    const input = page.querySelector<HTMLInputElement>("input[type=number]")!;
    await act(async () => setInputValue(input, "82"));
    expect(input.value).toBe("82");
    await act(async () => page.querySelector<HTMLButtonElement>("button[type=submit]")!.click());
    await act(async () => push({ event: "quotaChanged", view: makeStatus([source(91)], 3) }));
    await act(async () => save({ kind: "quotaStatus", view: makeStatus([source(82)], 2) }));
    await settle();

    expect(input.value).toBe("91");
    const status = page.querySelector<HTMLElement>('.quota-threshold-feedback[role="status"]');
    expect(status?.textContent).toBe("Updated from host: threshold is 91% used.");
    expect(status?.textContent).not.toContain("82%");
    expect(onSaid).toHaveBeenCalledWith("Updated quota threshold for Codex (Work) from host: 91% used.");
  });

  it("preserves newer user edits made while an earlier threshold save is still in flight", async () => {
    let push!: (event: HostEvent) => void;
    let save!: (answer: HostResponse) => void;
    const source = (pct: number) =>
      makeSource({ threshold: { scopeKey: "codex:sub:work", enabled: true, thresholdPct: pct } });
    const bridge = {
      onEvent(cb: typeof push) {
        push = cb;
        return () => undefined;
      },
      request(req: HostRequest) {
        return req.op === "quotaStatusGet"
          ? Promise.resolve({ kind: "quotaStatus", view: makeStatus([source(80)], 1) })
          : new Promise<HostResponse>((done) => {
              save = done;
            });
      },
    } as Bridge;

    const page = await mount(<QuotaSection bridge={bridge} supported connected hostLabel="Local" />);
    const input = page.querySelector<HTMLInputElement>("input[type=number]")!;
    await act(async () => setInputValue(input, "82"));
    await act(async () => page.querySelector<HTMLButtonElement>("button[type=submit]")!.click());

    // User edits the input to 75 while the 82% save is still in flight.
    await act(async () => setInputValue(input, "75"));
    expect(input.value).toBe("75");

    // Even if a newer host push arrives AND the earlier save finishes, the user's 75% draft is preserved.
    await act(async () => push({ event: "quotaChanged", view: makeStatus([source(91)], 3) }));
    await act(async () => save({ kind: "quotaStatus", view: makeStatus([source(82)], 2) }));
    await settle();

    expect(input.value).toBe("75");
    const status = page.querySelector<HTMLElement>('.quota-threshold-feedback[role="status"]');
    expect(status?.textContent).toBe("Earlier save finished; your newer edits are not saved yet.");

    // A subsequent push also respects dirty: true and does not clobber 75.
    await act(async () => push({ event: "quotaChanged", view: makeStatus([source(88)], 4) }));
    expect(input.value).toBe("75");
  });

  it("v42 revert to 80 made while an earlier threshold save is still in flight", async () => {
    let push!: (event: HostEvent) => void;
    let save!: (answer: HostResponse) => void;
    const source = (pct: number) =>
      makeSource({ threshold: { scopeKey: "codex:sub:work", enabled: true, thresholdPct: pct } });
    const bridge = {
      onEvent(cb: typeof push) {
        push = cb;
        return () => undefined;
      },
      request(req: HostRequest) {
        return req.op === "quotaStatusGet"
          ? Promise.resolve({ kind: "quotaStatus", view: makeStatus([source(80)], 1) })
          : new Promise<HostResponse>((done) => {
              save = done;
            });
      },
    } as Bridge;

    const page = await mount(<QuotaSection bridge={bridge} supported connected hostLabel="Local" />);
    const input = page.querySelector<HTMLInputElement>("input[type=number]")!;
    await act(async () => setInputValue(input, "82"));
    await act(async () => page.querySelector<HTMLButtonElement>("button[type=submit]")!.click());

    // User edits the input back to 80 while the 82% save is still in flight.
    await act(async () => setInputValue(input, "80"));
    expect(input.value).toBe("80");

    // Simulate the host broadcasting the 82% save, followed by the matching response.
    await act(async () => push({ event: "quotaChanged", view: makeStatus([source(82)], 2) }));
    await act(async () => save({ kind: "quotaStatus", view: makeStatus([source(82)], 2) }));
    await settle();

    expect(input.value).toBe("80");
    const status = page.querySelector<HTMLElement>('.quota-threshold-feedback[role="status"]');
    expect(status?.textContent).toBe("Earlier save finished; your newer edits are not saved yet.");

    // A subsequent push also respects dirty: true and does not clobber 80.
    await act(async () => push({ event: "quotaChanged", view: makeStatus([source(88)], 4) }));
    expect(input.value).toBe("80");
  });
});

describe("T-2134 passiveLive on-demand Check usage and activePoll Refresh all scoping", () => {
  function makePassiveClaude(over: Partial<QuotaSourceView> = {}): QuotaSourceView {
    const source = makeSource({
      scopeKey: "claude:sub:default",
      harness: "claude",
      provider: "claude",
      label: "Claude Code",
      billingMode: "subscription",
      support: "passiveLive",
      status: "unknown",
      freshness: "unknown",
      windows: [],
      canRefresh: true,
      threshold: { scopeKey: over.scopeKey ?? "claude:sub:default", enabled: false, thresholdPct: 90 },
      ...over,
    });
    if (over.usedPct === undefined) delete source.usedPct;
    if (over.observedAtMs === undefined) delete source.observedAtMs;
    if (over.profileLabel === undefined) delete source.profileLabel;
    return source;
  }

  it("QuotaRail renders Check usage with honest tooltip for passiveLive, scopes busy state away from '*', and shows errors", async () => {
    const claude = makePassiveClaude();
    const codex = makeSource({ scopeKey: "codex:sub:work", support: "activePoll", canRefresh: true });
    const onRefresh = vi.fn(async (_scopeKey: string) => ({ ok: false, error: "Claude CLI exited with status 1" }));

    const page = await mount(
      <QuotaRail
        sources={[codex, claude]}
        refreshingScopes={new Set()}
        onRefresh={onRefresh}
        onConfigure={() => undefined}
      />,
    );

    // Active poll source keeps Refresh with no extra tooltip.
    const codexBtn = page.querySelector<HTMLButtonElement>('.quota-trigger[data-scope="codex:sub:work"]')!;
    await act(async () => {
      codexBtn.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
      codexBtn.click();
    });
    const codexRefreshBtn = page.querySelector<HTMLButtonElement>(".quota-refresh-btn")!;
    expect(codexRefreshBtn.textContent).toBe("Refresh");
    expect(codexRefreshBtn.getAttribute("title")).toBeNull();
    expect(codexRefreshBtn.disabled).toBe(false);

    // Passive live source with canRefresh: true renders Check usage + honest tooltip.
    const claudeBtn = page.querySelector<HTMLButtonElement>('.quota-trigger[data-scope="claude:sub:default"]')!;
    await act(async () => {
      claudeBtn.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
      claudeBtn.click();
    });
    let claudeRefreshBtn = page.querySelector<HTMLButtonElement>(".quota-refresh-btn")!;
    expect(claudeRefreshBtn.textContent).toBe("Check usage");
    expect(claudeRefreshBtn.getAttribute("title")).toBe(PASSIVE_CHECK_TOOLTIP);
    expect(claudeRefreshBtn.disabled).toBe(false);

    // Clicking Check usage calls onRefresh(scopeKey) and shows error feedback on failure.
    await act(async () => {
      claudeRefreshBtn.click();
    });
    expect(onRefresh).toHaveBeenCalledWith("claude:sub:default");
    expect(page.querySelector<HTMLElement>('.quota-popover-error[role="alert"]')?.textContent).toBe(
      "Claude CLI exited with status 1",
    );

    // While refreshingScopes has claude.scopeKey, Check usage becomes disabled "Checking…".
    await act(async () => {
      root?.render(
        <QuotaRail
          sources={[codex, claude]}
          refreshingScopes={new Set(["claude:sub:default"])}
          onRefresh={onRefresh}
          onConfigure={() => undefined}
        />,
      );
    });
    claudeRefreshBtn = page.querySelector<HTMLButtonElement>(".quota-refresh-btn")!;
    expect(claudeRefreshBtn.textContent).toBe("Checking…");
    expect(claudeRefreshBtn.disabled).toBe(true);
    expect(claudeRefreshBtn.getAttribute("title")).toBe(PASSIVE_CHECK_TOOLTIP);

    // While bulk Refresh all ("*") runs, passiveLive stays idle "Check usage",
    // whereas activePoll becomes disabled "Refreshing…".
    await act(async () => {
      root?.render(
        <QuotaRail
          sources={[codex, claude]}
          refreshingScopes={new Set(["*"])}
          onRefresh={onRefresh}
          onConfigure={() => undefined}
        />,
      );
    });
    claudeRefreshBtn = page.querySelector<HTMLButtonElement>(".quota-refresh-btn")!;
    expect(claudeRefreshBtn.textContent).toBe("Check usage");
    expect(claudeRefreshBtn.disabled).toBe(false);

    await act(async () => {
      codexBtn.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
      codexBtn.click();
    });
    const codexBusyBtn = page.querySelector<HTMLButtonElement>(".quota-refresh-btn")!;
    expect(codexBusyBtn.textContent).toBe("Refreshing…");
    expect(codexBusyBtn.disabled).toBe(true);
  });

  it("QuotaSection hides Refresh all when only passiveLive sources exist, shows Checking… in flight, and formats Check failed errors", async () => {
    const claudeDefault = makePassiveClaude({ scopeKey: "claude:sub:default", canRefresh: true });
    const claudeCustom = makePassiveClaude({
      scopeKey: "claude:sub:custom",
      profileLabel: "Custom",
      canRefresh: false,
    });
    let resolveCheck!: (res: HostResponse) => void;
    const requests: HostRequest[] = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: (req): Promise<HostResponse> => {
        requests.push(req);
        if (req.op === "quotaStatusGet") {
          return Promise.resolve({ kind: "quotaStatus", view: makeStatus([claudeDefault, claudeCustom]) });
        }
        if (req.op === "quotaRefresh") {
          return new Promise<HostResponse>((done) => {
            resolveCheck = done;
          });
        }
        return Promise.resolve({ kind: "ok" });
      },
    };

    const page = await mount(<QuotaSection bridge={bridge} supported connected hostLabel="Local" />);
    await settle();

    // No activePoll sources -> header must NOT render a "Refresh all" button.
    const headButtons = [...page.querySelectorAll<HTMLButtonElement>(".quota-section-head button")];
    expect(headButtons).toHaveLength(0);

    // Custom passiveLive card with canRefresh: false hides the button.
    const customCard = page.querySelector<HTMLElement>('.quota-source-card[data-scope="claude:sub:custom"]')!;
    expect(customCard.querySelector(".quota-source-meta button")).toBeNull();

    // Default passiveLive card renders "Check usage" with the honest tooltip.
    const defaultCard = page.querySelector<HTMLElement>('.quota-source-card[data-scope="claude:sub:default"]')!;
    const checkBtn = defaultCard.querySelector<HTMLButtonElement>(".quota-source-meta button")!;
    expect(checkBtn.textContent).toBe("Check usage");
    expect(checkBtn.getAttribute("title")).toBe(PASSIVE_CHECK_TOOLTIP);
    expect(checkBtn.disabled).toBe(false);

    // Clicking Check usage sends scoped quotaRefresh and transitions to disabled "Checking…".
    await act(async () => {
      checkBtn.click();
    });
    expect(requests.filter((r) => r.op === "quotaRefresh")).toEqual([
      { op: "quotaRefresh", scope_key: "claude:sub:default" },
    ]);
    expect(checkBtn.textContent).toBe("Checking…");
    expect(checkBtn.disabled).toBe(true);

    // On failure, renders "Check failed: ..." with role="alert" and restores idle label.
    await act(async () => {
      resolveCheck({ kind: "error", code: "quota_error", message: "timed out waiting for status line" });
    });
    await settle();
    expect(checkBtn.textContent).toBe("Check usage");
    expect(checkBtn.disabled).toBe(false);
    expect(defaultCard.querySelector<HTMLElement>('.quota-threshold-feedback[role="alert"]')?.textContent).toBe(
      "Check failed: timed out waiting for status line",
    );
  });

  it("QuotaSection keeps passiveLive Check usage non-busy while Refresh all runs on activePoll sources and keeps Refresh failed prefix for activePoll", async () => {
    const codex = makeSource({ scopeKey: "codex:sub:work", support: "activePoll", canRefresh: true });
    const claude = makePassiveClaude({ scopeKey: "claude:sub:default", canRefresh: true });
    let resolveBulk!: (res: HostResponse) => void;
    let resolveCodex!: (res: HostResponse) => void;
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: (req): Promise<HostResponse> => {
        if (req.op === "quotaStatusGet") {
          return Promise.resolve({ kind: "quotaStatus", view: makeStatus([codex, claude]) });
        }
        if (req.op === "quotaRefresh") {
          return new Promise<HostResponse>((done) => {
            if (req.scope_key === undefined) resolveBulk = done;
            else resolveCodex = done;
          });
        }
        return Promise.resolve({ kind: "ok" });
      },
    };

    const page = await mount(<QuotaSection bridge={bridge} supported connected hostLabel="Local" />);
    await settle();

    const refreshAllBtn = page.querySelector<HTMLButtonElement>(".quota-section-head button")!;
    const codexCard = page.querySelector<HTMLElement>('.quota-source-card[data-scope="codex:sub:work"]')!;
    const claudeCard = page.querySelector<HTMLElement>('.quota-source-card[data-scope="claude:sub:default"]')!;
    const codexBtn = codexCard.querySelector<HTMLButtonElement>(".quota-source-meta button")!;
    const claudeBtn = claudeCard.querySelector<HTMLButtonElement>(".quota-source-meta button")!;

    expect(refreshAllBtn.textContent).toBe("Refresh all");
    expect(codexBtn.textContent).toBe("Refresh");
    expect(codexBtn.getAttribute("title")).toBeNull();
    expect(claudeBtn.textContent).toBe("Check usage");
    expect(claudeBtn.getAttribute("title")).toBe(PASSIVE_CHECK_TOOLTIP);

    // Start Refresh all ("*" in refreshingScopes).
    await act(async () => {
      refreshAllBtn.click();
    });
    expect(refreshAllBtn.textContent).toBe("Refreshing…");
    expect(refreshAllBtn.disabled).toBe(true);
    expect(codexBtn.textContent).toBe("Refreshing…");
    expect(codexBtn.disabled).toBe(true);
    // Passive Claude card stays idle and non-busy.
    expect(claudeBtn.textContent).toBe("Check usage");
    expect(claudeBtn.disabled).toBe(false);

    // Finish Refresh all.
    await act(async () => {
      resolveBulk({ kind: "quotaStatus", view: makeStatus([codex, claude], NOW + 10) });
    });
    await settle();
    expect(refreshAllBtn.textContent).toBe("Refresh all");
    expect(codexBtn.textContent).toBe("Refresh");
    expect(codexBtn.disabled).toBe(false);

    // Active poll error still formats as "Refresh failed: ...".
    await act(async () => {
      codexBtn.click();
    });
    await act(async () => {
      resolveCodex({ kind: "error", code: "quota_error", message: "app-server unreachable" });
    });
    await settle();
    expect(codexCard.querySelector<HTMLElement>('.quota-threshold-feedback[role="alert"]')?.textContent).toBe(
      "Refresh failed: app-server unreachable",
    );
  });

  it("T-2143 tracks simultaneous Refresh all + Claude Check usage independently and deduplicates same-key refreshes", async () => {
    const codex = makeSource({ scopeKey: "codex:sub:work", support: "activePoll", canRefresh: true });
    const claude = makePassiveClaude({ scopeKey: "claude:sub:default", canRefresh: true });

    const refreshRequests: HostRequest[] = [];
    let resolveBulk!: (res: HostResponse) => void;
    let resolveClaude!: (res: HostResponse) => void;
    let resolveCodex!: (res: HostResponse) => void;

    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: (req): Promise<HostResponse> => {
        if (req.op === "quotaStatusGet") {
          return Promise.resolve({ kind: "quotaStatus", view: makeStatus([codex, claude]) });
        }
        if (req.op === "quotaRefresh") {
          refreshRequests.push(req);
          return new Promise<HostResponse>((done) => {
            if (req.scope_key === undefined) resolveBulk = done;
            else if (req.scope_key === "claude:sub:default") resolveClaude = done;
            else resolveCodex = done;
          });
        }
        return Promise.resolve({ kind: "ok" });
      },
    };

    let exposedRefresh!: (scopeKey?: string) => Promise<{ ok: boolean; view?: QuotaStatusView; error?: string }>;
    function Harness() {
      const quota = useQuotaStatus({ bridge, supported: true, since: 1, scope: "local:1" });
      exposedRefresh = quota.refresh;
      return <QuotaSection bridge={bridge} supported connected hostLabel="Local" quota={quota} />;
    }

    const page = await mount(<Harness />);
    await settle();

    const refreshAllBtn = page.querySelector<HTMLButtonElement>(".quota-section-head button")!;
    const codexBtn = page.querySelector<HTMLButtonElement>('.quota-source-card[data-scope="codex:sub:work"] .quota-source-meta button')!;
    const claudeBtn = page.querySelector<HTMLButtonElement>('.quota-source-card[data-scope="claude:sub:default"] .quota-source-meta button')!;

    // 1. Click Refresh all -> bulk & Codex become disabled "Refreshing…", Claude stays enabled "Check usage".
    await act(async () => {
      refreshAllBtn.click();
    });
    expect(refreshRequests).toEqual([{ op: "quotaRefresh" }]);
    expect(refreshAllBtn.textContent).toBe("Refreshing…");
    expect(refreshAllBtn.disabled).toBe(true);
    expect(codexBtn.textContent).toBe("Refreshing…");
    expect(codexBtn.disabled).toBe(true);
    expect(claudeBtn.textContent).toBe("Check usage");
    expect(claudeBtn.disabled).toBe(false);

    // 2. Click Claude Check usage while bulk Refresh all is still in flight -> sends 1 Claude RPC;
    //    both "*" and "claude:sub:default" are busy simultaneously.
    await act(async () => {
      claudeBtn.click();
    });
    expect(refreshRequests).toEqual([
      { op: "quotaRefresh" },
      { op: "quotaRefresh", scope_key: "claude:sub:default" },
    ]);
    expect(claudeBtn.textContent).toBe("Checking…");
    expect(claudeBtn.disabled).toBe(true);
    expect(refreshAllBtn.textContent).toBe("Refreshing…");
    expect(refreshAllBtn.disabled).toBe(true);
    expect(codexBtn.textContent).toBe("Refreshing…");
    expect(codexBtn.disabled).toBe(true);

    // Triggering Claude again (and Refresh all again) while in flight deduplicates -> zero duplicate RPCs.
    let dupClaudePromise!: Promise<{ ok: boolean; view?: QuotaStatusView; error?: string }>;
    let dupBulkPromise!: Promise<{ ok: boolean; view?: QuotaStatusView; error?: string }>;
    await act(async () => {
      dupClaudePromise = exposedRefresh("claude:sub:default");
      dupBulkPromise = exposedRefresh();
    });
    expect(refreshRequests).toHaveLength(2);

    // 3. Resolve Claude first -> ONLY Claude returns to idle "Check usage";
    //    Refresh all and Codex STAY disabled "Refreshing…" until the bulk RPC resolves!
    const claudeView = makeStatus([codex, { ...claude, status: "measured", freshness: "fresh", usedPct: 37 }], NOW + 5);
    await act(async () => {
      resolveClaude({ kind: "quotaStatus", view: claudeView });
    });
    await settle();
    expect(await dupClaudePromise).toEqual({ ok: true, view: claudeView });
    expect(claudeBtn.textContent).toBe("Check usage");
    expect(claudeBtn.disabled).toBe(false);
    expect(refreshAllBtn.textContent).toBe("Refreshing…");
    expect(refreshAllBtn.disabled).toBe(true);
    expect(codexBtn.textContent).toBe("Refreshing…");
    expect(codexBtn.disabled).toBe(true);

    // 4. Resolve bulk RPC -> Refresh all and Codex return to idle.
    const bulkView = makeStatus([{ ...codex, usedPct: 50 }, { ...claude, status: "measured", freshness: "fresh", usedPct: 37 }], NOW + 10);
    await act(async () => {
      resolveBulk({ kind: "quotaStatus", view: bulkView });
    });
    await settle();
    expect(await dupBulkPromise).toEqual({ ok: true, view: bulkView });
    expect(refreshAllBtn.textContent).toBe("Refresh all");
    expect(refreshAllBtn.disabled).toBe(false);
    expect(codexBtn.textContent).toBe("Refresh");
    expect(codexBtn.disabled).toBe(false);

    // 5. Independent activePoll refresh disables Refresh all without disabling Claude;
    //    independent Claude Check usage does not disable Refresh all.
    await act(async () => {
      codexBtn.click();
    });
    expect(codexBtn.textContent).toBe("Refreshing…");
    expect(codexBtn.disabled).toBe(true);
    expect(refreshAllBtn.textContent).toBe("Refresh all");
    expect(refreshAllBtn.disabled).toBe(true);
    expect(claudeBtn.textContent).toBe("Check usage");
    expect(claudeBtn.disabled).toBe(false);

    await act(async () => {
      resolveCodex({ kind: "quotaStatus", view: bulkView });
    });
    await settle();
    expect(refreshAllBtn.disabled).toBe(false);
    expect(codexBtn.disabled).toBe(false);

    await act(async () => {
      claudeBtn.click();
    });
    expect(claudeBtn.textContent).toBe("Checking…");
    expect(claudeBtn.disabled).toBe(true);
    expect(refreshAllBtn.disabled).toBe(false);
    expect(codexBtn.disabled).toBe(false);

    await act(async () => {
      resolveClaude({ kind: "quotaStatus", view: bulkView });
    });
    await settle();
    expect(claudeBtn.textContent).toBe("Check usage");
    expect(claudeBtn.disabled).toBe(false);
  });

  it("T-2143 deduplicates concurrent same-key useQuotaStatus.refresh calls into a single RPC and resolves identically", async () => {
    const codex = makeSource({ scopeKey: "codex:sub:work", support: "activePoll", canRefresh: true });
    const refreshCalls: HostRequest[] = [];
    let resolveRpc!: (res: HostResponse) => void;
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: (req): Promise<HostResponse> => {
        if (req.op === "quotaStatusGet") {
          return Promise.resolve({ kind: "quotaStatus", view: makeStatus([codex], NOW) });
        }
        if (req.op === "quotaRefresh") {
          refreshCalls.push(req);
          return new Promise<HostResponse>((done) => {
            resolveRpc = done;
          });
        }
        return Promise.resolve({ kind: "ok" });
      },
    };

    let quotaState!: ReturnType<typeof useQuotaStatus>;
    function Probe() {
      quotaState = useQuotaStatus({ bridge, supported: true, since: 1, scope: "local:1" });
      return <span data-testid="scopes">{[...quotaState.refreshingScopes].join(",")}</span>;
    }

    const page = await mount(<Probe />);
    await settle();

    let p1!: ReturnType<typeof quotaState.refresh>;
    let p2!: ReturnType<typeof quotaState.refresh>;
    await act(async () => {
      p1 = quotaState.refresh("codex:sub:work");
      p2 = quotaState.refresh("codex:sub:work");
    });

    expect(p1).toBe(p2);
    expect(refreshCalls).toEqual([{ op: "quotaRefresh", scope_key: "codex:sub:work" }]);
    expect(page.querySelector('[data-testid="scopes"]')?.textContent).toBe("codex:sub:work");

    const updatedView = makeStatus([{ ...codex, usedPct: 71 }], NOW + 20);
    await act(async () => {
      resolveRpc({ kind: "quotaStatus", view: updatedView });
    });
    await settle();

    const [r1, r2] = await Promise.all([p1, p2]);
    expect(r1).toEqual({ ok: true, view: updatedView });
    expect(r2).toEqual({ ok: true, view: updatedView });
    expect(page.querySelector('[data-testid="scopes"]')?.textContent).toBe("");

    // After settlement, a new refresh for the same key issues a fresh RPC.
    let p3!: ReturnType<typeof quotaState.refresh>;
    await act(async () => {
      p3 = quotaState.refresh("codex:sub:work");
    });
    expect(refreshCalls).toHaveLength(2);
    await act(async () => {
      resolveRpc({ kind: "quotaStatus", view: updatedView });
    });
    await settle();
    expect(await p3).toEqual({ ok: true, view: updatedView });
    expect(page.querySelector('[data-testid="scopes"]')?.textContent).toBe("");
  });

  it("T-2144 rejects stale refresh responses after support off/on or A->B->A scope toggle without clobbering newer state", async () => {
    const codex = makeSource({ scopeKey: "codex:sub:work", support: "activePoll", canRefresh: true, usedPct: 10 });
    const resolvers: Array<(res: HostResponse) => void> = [];
    const bridge: Bridge = {
      onEvent: () => () => undefined,
      request: (req): Promise<HostResponse> => {
        if (req.op === "quotaStatusGet") {
          return Promise.resolve({ kind: "quotaStatus", view: makeStatus([codex], NOW) });
        }
        if (req.op === "quotaRefresh") {
          return new Promise<HostResponse>((done) => {
            resolvers.push(done);
          });
        }
        return Promise.resolve({ kind: "ok" });
      },
    };

    let quotaState!: ReturnType<typeof useQuotaStatus>;
    function Probe({ supported, scope }: { supported: boolean; scope: string }) {
      quotaState = useQuotaStatus({ bridge, supported, since: 1, scope });
      return (
        <div>
          <span data-testid="pct">{quotaState.status?.sources[0]?.usedPct ?? ""}</span>
          <span data-testid="scopes">{[...quotaState.refreshingScopes].join(",")}</span>
        </div>
      );
    }

    const page = await mount(<Probe supported scope="A" />);
    await settle();
    expect(page.querySelector('[data-testid="pct"]')?.textContent).toBe("10");

    let oldRefresh!: ReturnType<typeof quotaState.refresh>;
    await act(async () => {
      oldRefresh = quotaState.refresh("codex:sub:work");
    });

    // Toggle A -> B -> A while the first refresh is still in flight, then start a fresh refresh on A.
    await act(async () => {
      root?.render(<Probe supported scope="B" />);
    });
    await act(async () => {
      root?.render(<Probe supported scope="A" />);
    });
    await settle();

    let newRefresh!: ReturnType<typeof quotaState.refresh>;
    await act(async () => {
      newRefresh = quotaState.refresh("codex:sub:work");
    });
    expect(resolvers).toHaveLength(2);

    // Resolving the stale first refresh must NOT apply 98% or clear the active second refresh!
    await act(async () => {
      resolvers[0]!({ kind: "quotaStatus", view: makeStatus([{ ...codex, usedPct: 98 }], NOW + 50) });
    });
    await settle();
    expect(await oldRefresh).toEqual({ ok: false, error: "Host changed while refreshing." });
    expect(page.querySelector('[data-testid="pct"]')?.textContent).toBe("10");
    expect(page.querySelector('[data-testid="scopes"]')?.textContent).toBe("codex:sub:work");

    // Resolving the active second refresh applies cleanly.
    const nextView = makeStatus([{ ...codex, usedPct: 22 }], NOW + 60);
    await act(async () => {
      resolvers[1]!({ kind: "quotaStatus", view: nextView });
    });
    await settle();
    expect(await newRefresh).toEqual({ ok: true, view: nextView });
    expect(page.querySelector('[data-testid="pct"]')?.textContent).toBe("22");
    expect(page.querySelector('[data-testid="scopes"]')?.textContent).toBe("");
  });
});
