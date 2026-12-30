// The made-up host's harnesses, and what each gets for Browser Use and Computer Use.

import type { BrowserRuntimeStatusView } from "../bindings/BrowserRuntimeStatusView";
import type { CapabilityKind } from "../bindings/CapabilityKind";
import type { DesktopReadinessView } from "../bindings/DesktopReadinessView";
import type { HarnessCapabilityRow } from "../bindings/HarnessCapabilityRow";
import type { HarnessNativeSource } from "../bindings/HarnessNativeSource";
import type { HostCapabilitiesView } from "../bindings/HostCapabilitiesView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import { PERSISTENT_BROWSER } from "./fixtureBrowser";

/** What ConsensFlow's browser runtime is pinned to on the made-up host. */
const PLAYWRIGHT_VERSION = "1.66.0";
const CHROMIUM_REVISION = "1259";
/** How long the made-up install takes: long enough for its progress to be seen. */
export const FIXTURE_PROVISION_MS = 1800;

/**
 * ConsensFlow's desktop control on the made-up host, as a Mac at its screen tells it: Accessibility
 * granted, Screen Recording not, which semantic control does not need.
 */
const COMPUTER_RUNTIME: DesktopReadinessView = {
  sessionClass: "macos-aqua",
  engineAvailable: true,
  engineName: "made-up engine",
  engineVersion: "0.0.0",
  semanticSupported: true,
  imageSupported: false,
  inputSupported: true,
  accessibilityGranted: true,
  screenRecordingGranted: false,
  responsibleApp: "ConsensFlow.app",
  evidenceLevel: "probe-only",
  relaunchRequired: false,
};
/** The same Mac with no desktop engine on it, in the host's words for that. */
const NO_DESKTOP_ENGINE: DesktopReadinessView = {
  sessionClass: "macos-aqua",
  engineAvailable: false,
  engineName: "none",
  semanticSupported: false,
  imageSupported: false,
  inputSupported: false,
  accessibilityGranted: true,
  screenRecordingGranted: false,
  responsibleApp: "ConsensFlow.app",
  evidenceLevel: "probe-only",
  relaunchRequired: false,
  reason: "Reviewed ConsensFlow Computer Use engine (agent-desktop) is not installed or failed manifest verification.",
  remediation: "Install the CF4-reviewed agent-desktop runtime and matching manifest, then Run checks.",
};

/**
 * The seven harnesses as the made-up host finds them: five installed, and which of the two
 * capabilities each has an integration of its own for. Codex's own two come as one plugin.
 */
export const HARNESSES: ReadonlyArray<{
  id: string;
  name: string;
  installed: boolean;
  native: readonly CapabilityKind[];
  nativeSources?: Partial<Record<CapabilityKind, readonly HarnessNativeSource[]>>;
  coupled?: true;
}> = [
  {
    id: "claude",
    name: "Claude Code",
    installed: true,
    native: ["browserUse", "computerUse"],
    nativeSources: {
      browserUse: [{ name: "claude-in-chrome", kind: "builtInEnabledProject", configSource: "claudeProjectConfig", onSwitchToConsensflow: "autoDisabled" }],
      computerUse: [{ name: "computer-use", kind: "builtInAvailable", configSource: "builtIn", onSwitchToConsensflow: "autoDisabled" }],
    },
  },
  {
    id: "codex",
    name: "Codex",
    installed: true,
    native: ["browserUse", "computerUse"],
    nativeSources: {
      browserUse: [
        { name: "chrome", kind: "plugin", configSource: "codexConfigToml", onSwitchToConsensflow: "autoDisabledWhenBothConsensFlow" },
        { name: "cua_repl", kind: "builtInEnabledGlobal", configSource: "codexConfigToml", onSwitchToConsensflow: "autoDisabledWhenBothConsensFlow" },
      ],
      computerUse: [{ name: "cua_repl", kind: "builtInEnabledGlobal", configSource: "codexConfigToml", onSwitchToConsensflow: "autoDisabledWhenBothConsensFlow" }],
    },
    coupled: true,
  },
  { id: "pi", name: "Pi", installed: true, native: [] },
  {
    id: "devin",
    name: "Devin",
    installed: true,
    native: ["browserUse", "computerUse"],
    nativeSources: {
      browserUse: [
        { name: "browser_preview", kind: "builtInAvailable", configSource: "builtIn", onSwitchToConsensflow: "autoDisabled" },
        { name: "playwright", classifier: "@playwright/mcp", kind: "personalMcp", configSource: "devinConfigJson", onSwitchToConsensflow: "manualDisableRequired" },
      ],
      computerUse: [{ name: "computer", kind: "builtInAvailable", configSource: "builtIn", onSwitchToConsensflow: "autoDisabled" }],
    },
  },
  { id: "muse", name: "Muse Code", installed: false, native: [] },
  { id: "agy", name: "Antigravity", installed: false, native: [] },
  {
    id: "grok",
    name: "Grok Build",
    installed: true,
    // It has neither of its own: only what the person added to it.
    native: ["browserUse"],
    nativeSources: {
      browserUse: [{ name: "playwright", classifier: "@playwright/mcp", kind: "personalMcp", configSource: "grokConfigToml", onSwitchToConsensflow: "toolsExcludedServerStarts" }],
    },
  },
];
const CAPABILITY_KINDS: readonly CapabilityKind[] = ["browserUse", "computerUse"];
const MACHINE_LABEL = "demo (macos/aarch64)";
/** What the host notes of every harness's own integration. */
const NATIVE_NOTE = "Stop ends the terminal; it does not coordinate a harness's own tool.";

export interface CapabilitiesSeed {
  /** Its two choices, where they are not both Native. */
  capabilities?: Partial<Pick<HostCapabilitiesView["settings"], "browserUse" | "computerUse">>;
  nativeMemoryEnabled?: boolean;
  /** ConsensFlow's browser runtime is on it from the start, and its checks have passed. */
  ready?: boolean;
  /** No desktop engine is on it. */
  noDesktopEngine?: boolean;
}

export class FixtureCapabilities {
  /** The made-up host's two choices, kept as the host keeps them: a save changes the one it names. */
  private settings: HostCapabilitiesView["settings"];
  private nativeMemoryEnabled: boolean;
  /** ConsensFlow's browser runtime is not on the made-up host until it is asked for. */
  private runtimeInstalled: boolean;
  private verifiedAtMs: number | undefined;
  private readonly computerRuntime: DesktopReadinessView;

  constructor(
    seed: CapabilitiesSeed,
    private readonly tell: (event: HostEvent) => void,
  ) {
    this.settings = { browserUse: "native", computerUse: "native", revision: 0, ...seed.capabilities };
    this.nativeMemoryEnabled = seed.nativeMemoryEnabled ?? false;
    this.runtimeInstalled = seed.ready === true;
    this.verifiedAtMs = seed.ready ? Date.now() : undefined;
    this.computerRuntime = seed.noDesktopEngine ? NO_DESKTOP_ENGINE : COMPUTER_RUNTIME;
  }

  answer(request: Extract<HostRequest, { op: "hostCapabilitiesGet" | "hostCapabilitiesSet" | "hostCapabilitiesVerify" }>): HostResponse {
    if (request.op === "hostCapabilitiesSet") {
      const browserUse = request.browser_use ?? this.settings.browserUse;
      const computerUse = request.computer_use ?? this.settings.computerUse;
      const modesChanged = browserUse !== this.settings.browserUse || computerUse !== this.settings.computerUse;
      if (modesChanged) {
        this.settings = { browserUse, computerUse, revision: this.settings.revision + 1 };
        this.verifiedAtMs = undefined;
      }
      const memory = request.native_memory_enabled ?? this.nativeMemoryEnabled;
      if (modesChanged || memory !== this.nativeMemoryEnabled) {
        this.nativeMemoryEnabled = memory;
        this.tell({ event: "hostCapabilitiesChanged" });
      }
    } else if (request.op === "hostCapabilitiesVerify") {
      this.verifiedAtMs = Date.now();
    }
    return this.told();
  }

  /** ConsensFlow's browser runtime is installed. */
  provisioned(): HostResponse {
    this.runtimeInstalled = true;
    return this.told();
  }

  private told(): HostResponse {
    return { kind: "hostCapabilities", view: this.view() };
  }

  /** The made-up host's capabilities as they now are: its choices, and whether its browser runtime is installed. */
  private view(): HostCapabilitiesView {
    const browserRuntime: BrowserRuntimeStatusView = {
      state: this.runtimeInstalled ? "ready" : "missingRuntime",
      canAutoProvision: !this.runtimeInstalled,
      pinnedPlaywrightVersion: PLAYWRIGHT_VERSION,
      expectedChromiumRevision: CHROMIUM_REVISION,
      ...(this.runtimeInstalled
        ? { installedPlaywrightVersion: PLAYWRIGHT_VERSION, installedChromiumRevision: CHROMIUM_REVISION }
        : { detail: "ConsensFlow's host-private browser runtime is not installed yet. Run setup from Host Settings to install it automatically." }),
      ...PERSISTENT_BROWSER,
      // The install ends with a disposable self-test.
      disposableVerified: this.runtimeInstalled,
    };
    return {
      settings: this.settings,
      nativeMemoryEnabled: this.nativeMemoryEnabled,
      rows: this.rowsOf(),
      ...(this.verifiedAtMs === undefined ? {} : { verifiedAtMs: this.verifiedAtMs }),
      hostPlatform: "macos/aarch64",
      isHeadless: false,
      authBrowserSupported: true,
      browserRuntime,
      computerRuntime: this.computerRuntime,
    };
  }

  /**
   * What each harness gets for the host's two choices, as the host plans it: nothing where it is
   * not installed, its own integration where Native is chosen and it has one, ConsensFlow's where
   * that is chosen and ready. Codex switches its own two off only together: where only one of its
   * rows would follow ConsensFlow, that one is kept Native too, and says which stands in the way,
   * the other choice or the other replacement.
   */
  private rowsOf(): HarnessCapabilityRow[] {
    const verified = this.verifiedAtMs !== undefined;
    const ready: Record<CapabilityKind, boolean> = { browserUse: this.runtimeInstalled, computerUse: this.computerRuntime.engineAvailable };
    const follows = (row: HarnessCapabilityRow) => row.effectiveIntegration === "consensflow";
    return HARNESSES.flatMap((harness) => {
      const rows = CAPABILITY_KINDS.map((capability): HarnessCapabilityRow => {
        const chosen = this.settings[capability];
        const fallback = harness.native.includes(capability) ? "native" : "none";
        const sources = harness.installed ? harness.nativeSources?.[capability] : undefined;
        const row = (over: Pick<HarnessCapabilityRow, "effectiveIntegration" | "state" | "reason"> & { remediation?: string }): HarnessCapabilityRow => ({
          harness: harness.id,
          capability,
          chosen,
          machineLabel: MACHINE_LABEL,
          needsRelaunch: false,
          detectedConflicts: [],
          ...(sources?.length ? { nativeSources: sources.map((one) => ({ ...one })) } : {}),
          ...over,
        });
        if (!harness.installed) {
          return row({ effectiveIntegration: "none", state: "unsupported", reason: "harnessNotInstalled", remediation: `Install ${harness.name} on this host to enable this harness.` });
        }
        if (chosen === "native") {
          return fallback === "native"
            ? row({ effectiveIntegration: "native", state: verified ? "unverified" : "enabled", reason: "nativeNotProbed", remediation: NATIVE_NOTE })
            : row({ effectiveIntegration: "none", state: "unsupported", reason: "noNativeIntegration" });
        }
        if (!ready[capability]) {
          return capability === "browserUse"
            ? row({ effectiveIntegration: fallback, state: "unavailable", reason: "browserMissing", remediation: "ConsensFlow's host-private browser runtime is not installed yet." })
            : row({ effectiveIntegration: fallback, state: "unavailable", reason: "engineMissing", remediation: "Reviewed ConsensFlow Computer Use engine (agent-desktop) is not installed on this host." });
        }
        return row({ effectiveIntegration: "consensflow", ...(verified ? { state: "working", reason: "verified" } : { state: "enabled", reason: "launchConfigured" }) });
      });
      const held = harness.coupled && rows.filter(follows).length === 1 ? rows.find(follows) : undefined;
      if (held) {
        const other = rows.find((row) => row !== held);
        Object.assign(
          held,
          { effectiveIntegration: "native", state: "unavailable" },
          other && ready[other.capability]
            ? { reason: "nativeCoupled", remediation: `Set both Browser Use and Computer Use to ConsensFlow, or both to Native, for ${harness.name} to follow.` }
            : {
                reason: "nativeCoupledReplacementNotReady",
                remediation: `${harness.name} bundles Browser Use and Computer Use together and stays Native until both ConsensFlow replacements are ready and selected.`,
              },
        );
      }
      return rows;
    });
  }
}
