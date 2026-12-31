import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { BrowserRuntimeState } from "../../bindings/BrowserRuntimeState";
import type { BrowserRuntimeStatusView } from "../../bindings/BrowserRuntimeStatusView";
import type { CapabilityKind } from "../../bindings/CapabilityKind";
import type { CapabilityMode } from "../../bindings/CapabilityMode";
import type { DesktopReadinessView } from "../../bindings/DesktopReadinessView";
import type { HarnessCapabilityRow } from "../../bindings/HarnessCapabilityRow";
import type { HarnessCapabilityState } from "../../bindings/HarnessCapabilityState";
import type { HarnessEffectiveIntegration } from "../../bindings/HarnessEffectiveIntegration";
import type { HarnessNativeSource } from "../../bindings/HarnessNativeSource";
import type { HostCapabilitiesView } from "../../bindings/HostCapabilitiesView";
import type { NativeConfigSource } from "../../bindings/NativeConfigSource";
import type { Bridge } from "../../host/bridge";
import { type CapabilitiesAnswer, requestCapabilities, watchCapabilities } from "../../host/capabilities";
import { insideTheShell, openDesktopControlSettings, openScreenRecordingSettings } from "../../host/tauriShell";
import { BrowserAuthDialog } from "../browser/BrowserAuthDialog";
import { PersistentBrowserNotice } from "../browser/BrowserAuthPanel";
import { useLatest } from "../hooks";
import { listed } from "../projectForms";
import { harnessName } from "../words";
import "../../styles/capabilities.css";

/** A settings section's save state, told to the dialog so closing waits for a save in flight. */
export type SaveState = "idle" | "saving" | "refused";

/** The two integrations in the harness table. Native memory is set separately. */
export const CAPABILITIES: ReadonlyArray<{ kind: CapabilityKind; title: string; column: string; means: Record<CapabilityMode, string> }> = [
  {
    kind: "browserUse",
    title: "Browser Use",
    column: "Browser",
    means: {
      native: "Each harness keeps its own browser tools.",
      consensflow: "ConsensFlow's browser, wherever a harness's own can be switched off.",
    },
  },
  {
    kind: "computerUse",
    title: "Computer Use",
    column: "Computer",
    means: {
      native: "Each harness keeps its own desktop control.",
      consensflow: "ConsensFlow's desktop control, wherever a harness's own can be switched off.",
    },
  },
];
export const INTEGRATIONS: Record<HarnessEffectiveIntegration, string> = { native: "Native", consensflow: "ConsensFlow", none: "—" };
const MODES = [
  { value: "native", label: INTEGRATIONS.native },
  { value: "consensflow", label: INTEGRATIONS.consensflow },
] as const;
const MEMORY = {
  kind: "nativeMemory",
  title: "Native Harness Memory",
  means: {
    off: "ConsensFlow turns off native memory on supported launches.",
    native: "Each harness uses its own memory settings.",
  },
};
const MEMORY_OFF = { value: "off", label: "Off in ConsensFlow" } as const;
const MEMORY_NATIVE = { value: "native", label: "Native" } as const;
const MEMORY_MODES = [MEMORY_OFF, MEMORY_NATIVE];
const memoryMode = (enabled: boolean) => enabled ? MEMORY_NATIVE : MEMORY_OFF;
/** A word of a newer host, which this window has no name for, is shown as the host wrote it. */
const integrationName = (word: HarnessEffectiveIntegration) => (INTEGRATIONS as Record<string, string | undefined>)[word] ?? word;
const otherTitle = (kind: CapabilityKind) => CAPABILITIES.find((one) => one.kind !== kind)?.title ?? "";

/**
 * A harness that can switch its own Browser Use and Computer Use off only together keeps both
 * until ConsensFlow's two are chosen and ready. The host says which of the two stands in the way:
 * the choice (both replacements are ready, and only one is chosen), or a replacement.
 */
const COUPLED_CHOICE = "nativeCoupled";
const COUPLED_NOT_READY = "nativeCoupledReplacementNotReady";
/** A harness that is not on this host: named in one line under the table, with no row of its own. */
export const NOT_INSTALLED = "harnessNotInstalled";
/** A harness with no integration of its own for a capability left at Native: nothing is wrong, and nothing is there. */
const NO_NATIVE = "noNativeIntegration";

/**
 * Why a harness does not get what was chosen, in a few words. A reason with no words here is
 * shown as the host wrote it.
 */
const PROBLEMS: Record<string, string> = {
  noDisplay: "No display to control",
  session0: "Host runs outside the desktop session",
  osNotSupported: "Not supported on this operating system",
  configUnreadable: "Its settings could not be read",
  hookPathUnsupported: "Its launch path is not supported",
  personalServerNotDisableable: "A server of its own cannot be switched off",
  memberCustomArgsConflict: "A team member's launch arguments bring in their own",
  nativeDisableFailed: "Its own could not be switched off",
  engineMissing: "Engine not installed",
  permissionMissing: "Permission not granted",
  browserMissing: "Browser runtime not installed",
};
const isCoupled = (row: HarnessCapabilityRow) => row.reason === COUPLED_CHOICE || row.reason === COUPLED_NOT_READY;
const problemOf = (row: HarnessCapabilityRow) => (isCoupled(row) ? `Kept with its ${otherTitle(row.capability)}` : (PROBLEMS[row.reason] ?? row.reason));

/**
 * Reasons that are the host's and not one harness's: what to do about them is said once, beside
 * the choice, and each row only names them.
 */
const HOST_REASONS: ReadonlySet<string> = new Set(["engineMissing", "permissionMissing", "browserMissing", "noDisplay", "session0"]);

/** Whether a harness does not get what was chosen for it, or cannot use what it gets. */
export const needsAttention = (row: HarnessCapabilityRow) => row.state === "unavailable" || (row.chosen === "consensflow" && row.effectiveIntegration !== "consensflow");
/** What to do about a row, where the row itself says it: not what is said once for the host, or for a bundle over the table. */
const fixOf = (row: HarnessCapabilityRow) => (needsAttention(row) && !isCoupled(row) && !HOST_REASONS.has(row.reason) ? row.remediation : undefined);

/** The states of ConsensFlow's browser runtime on a host, in a word or two each. */
const RUNTIME_STATES: Record<BrowserRuntimeState, string> = {
  ready: "Ready",
  provisioning: "Installing",
  missingRuntime: "Not installed",
  missingBrowser: "Browser not installed",
  revisionMismatch: "Out of date",
  failed: "Install failed",
  missingNode: "Needs Node.js",
  missingNpm: "Needs npm",
};

/** The states the host can put right by itself, and what the button that asks it to is called. */
const RUNTIME_ACTS: Partial<Record<BrowserRuntimeState, string>> = {
  ready: "Repair runtime",
  missingRuntime: "Install runtime",
  missingBrowser: "Install runtime",
  revisionMismatch: "Repair runtime",
  failed: "Repair runtime",
};

/**
 * What would put the runtime right, where the host can do that by itself. Nothing while it is
 * being installed, nothing when it needs no repair, and nothing while something is to be installed
 * by hand first.
 */
const runtimeAct = (runtime: BrowserRuntimeStatusView | undefined): string | undefined =>
  runtime?.canAutoProvision && runtime.manualPrerequisite === undefined ? RUNTIME_ACTS[runtime.state] : undefined;

const installingSaid = (hostLabel: string) => `Installing ConsensFlow browser runtime on ${hostLabel}…`;

/** While the host installs the runtime for someone else (another window, or this one before it was closed), it is read again this often. */
const INSTALL_REREAD_MS = 3000;
/** While this window waits for an install it started, it reads step progress from the host this often. */
const INSTALL_ACTIVE_REREAD_MS = 1000;

type Change = Partial<Record<CapabilityKind, CapabilityMode>> & { nativeMemoryEnabled?: boolean };
type Busy = { act: "save"; change: Change } | { act: "check" } | { act: "install" };

/** A harness and its rows, one for each capability the host told of. */
type Harness = [id: string, rows: HarnessCapabilityRow[]];

/** Each harness's rows together, the harnesses in the order the host first named them. */
function byHarness(rows: readonly HarnessCapabilityRow[]): Harness[] {
  const groups = new Map<string, HarnessCapabilityRow[]>();
  for (const row of rows) {
    const group = groups.get(row.harness);
    if (group) {
      group.push(row);
    } else {
      groups.set(row.harness, [row]);
    }
  }
  return [...groups];
}

const namesOf = (rows: readonly HarnessCapabilityRow[]) => [...new Set(rows.map((row) => harnessName(row.harness)))];

/** One capability's two choices, side by side, and under them what the choice made needs on this host. Picking one saves it. */
function CapabilityChoice<Mode extends string>({
  capability,
  modes,
  value,
  saving,
  locked,
  onChoose,
  children,
}: {
  capability: { kind: string; title: string; means: Record<Mode, string> };
  modes: readonly { value: Mode; label: string }[];
  value: Mode;
  /** This choice is sent and not answered. */
  saving: boolean;
  /** No pick is taken now. Said, not enforced by the inputs: one made unusable would drop the keyboard. */
  locked: boolean;
  onChoose: (mode: Mode) => void;
  children?: React.ReactNode;
}) {
  const meaningId = useId();
  return (
    <fieldset className="capability-choice" data-capability={capability.kind} aria-busy={saving ? "true" : undefined} aria-describedby={meaningId}>
      <legend>{capability.title}</legend>
      <div className="capability-switch">
        {modes.map(({ value: mode, label }) => (
          <label key={mode} className="capability-option" data-selected={value === mode ? "true" : undefined}>
            <input type="radio" name={`capability-${capability.kind}`} value={mode} checked={value === mode} aria-disabled={locked ? "true" : undefined} onChange={() => onChoose(mode)} />
            <span>{label}</span>
          </label>
        ))}
      </div>
      <p className="capability-meaning" id={meaningId}>{saving ? "Saving…" : capability.means[value]}</p>
      {children}
    </fieldset>
  );
}

function MemoryNotes() {
  return (
    <>
      <dl className="capability-memory-groups">
        <dt>Controlled per launch</dt>
        <dd>Claude Code, Codex, Muse Code, Grok Build and Antigravity (local launches when the CLI supports <code>--disable-memory</code>).</dd>
        <dt>No native harness memory</dt>
        <dd>Pi</dd>
        <dt>No local per-launch switch</dt>
        <dd>Devin CLI</dd>
      </dl>
      <p className="capability-meaning capability-memory-note">
        Changes apply on the next terminal start. <code>--blind</code> tasks always keep native memory off where supported.
        This setting never edits your <code>CLAUDE.md</code>, <code>AGENTS.md</code> or personal config files.
      </p>
    </>
  );
}

/**
 * ConsensFlow's browser on this host, while Browser Use is set to it: in a word whether its
 * runtime is ready, and where it is not, why, and the one button that has the host put it right.
 * What must be installed by hand first is said in the host's words. Beside it, the way to the
 * host's CF4 browser, to sign in ahead of the agents or to clear what is saved.
 */
function BrowserReadiness({
  runtime,
  installing,
  idle,
  onInstall,
  openBrowser,
}: {
  /** None on a host that tells of no runtime. */
  runtime: BrowserRuntimeStatusView | undefined;
  /** The runtime is being installed now, for this window or another. */
  installing: boolean;
  /** Whether anything can be asked of the host now. */
  idle: boolean;
  onInstall: () => void;
  /** The button that opens the host's CF4 browser, where the host keeps one. */
  openBrowser: React.ReactNode;
}) {
  const state = runtime === undefined ? undefined : installing ? "provisioning" : runtime.state;
  const act = runtimeAct(runtime);
  if (runtime === undefined && !openBrowser) {
    return null;
  }
  // The host's own words where they tell what the window cannot: live install step detail once the
  // host reports provisioning (hiding stale pre-install detail before the first poll answers), why
  // an install failed, why a ready runtime still offers repair or needs a manual prerequisite (such
  // as missing Lighthouse or npm), or what it found of Node.js.
  const means =
    runtime !== undefined &&
    state === runtime.state &&
    runtime.detail !== undefined &&
    runtime.detail !== "" &&
    (state === "ready"
      ? act !== undefined || runtime.manualPrerequisite !== undefined
      : state === "provisioning" || act === undefined || state === "failed")
      ? runtime.detail
      : undefined;
  return (
    <div className="capability-readiness" data-capability="browserUse">
      <div className="capability-readiness-line">
        {state !== undefined ? (
          <span className="capability-chip" data-state={state} data-tone={state === "ready" ? "ok" : state === "provisioning" ? "busy" : state === "failed" ? "danger" : "warn"}>
            {RUNTIME_STATES[state] ?? state}
          </span>
        ) : null}
        {/* Under way, the state says so: there is nothing to press for it. */}
        {act !== undefined && !installing ? (
          <button type="button" className="quiet-button" disabled={!idle} onClick={onInstall}>
            {act}
          </button>
        ) : null}
        {openBrowser}
      </div>
      {installing ? <span className="capability-progress" aria-hidden="true" /> : null}
      {means !== undefined ? <p className="capability-said">{means}</p> : null}
      {runtime?.manualPrerequisite !== undefined ? <p className="capability-fix">{runtime.manualPrerequisite}</p> : null}
    </div>
  );
}

/** The desktop sessions a host tells of, in plain words, and whether there is a desktop in them to control. */
const SESSIONS: Record<string, { label: string; desktop: boolean }> = {
  "macos-aqua": { label: "Interactive macOS (Aqua)", desktop: true },
  "macos-headless": { label: "Headless macOS (no GUI session)", desktop: false },
  "windows-interactive": { label: "Interactive Windows session", desktop: true },
  "windows-session-0": { label: "Windows Session 0 (no desktop)", desktop: false },
  "linux-x11": { label: "Interactive Linux (X11)", desktop: true },
  "linux-wayland": { label: "Interactive Linux (Wayland)", desktop: true },
  "linux-headless": { label: "Headless Linux (no display)", desktop: false },
};

/**
 * Names the macOS desktop-control permission from what the host reported, honoring Apple's
 * macOS 27.3+ (`System & App Protection Override`), macOS 27.0–27.2 (`Device Control and Data
 * Access`), and macOS <= 26 (`Accessibility`) naming without inventing a version the host did
 * not report.
 */
function macosPermissionLabels(runtime: DesktopReadinessView): { chip: string; diagnostic: string; button: string } {
  const hint = `${runtime.reason ?? ""} ${runtime.remediation ?? ""}`;
  if (/System & App Protection Override/i.test(hint)) {
    return {
      chip: "Protection Override not granted",
      diagnostic: "System & App Protection Override",
      button: "Open Privacy & Security",
    };
  }
  if (/Device Control and Data Access/i.test(hint)) {
    return {
      chip: "Device Control not granted",
      diagnostic: "Device Control and Data Access",
      button: "Open Privacy & Security",
    };
  }
  return {
    chip: "Accessibility not granted",
    diagnostic: "Accessibility",
    button: "Open Privacy & Security",
  };
}

/**
 * What stands in the way of ConsensFlow's desktop control on this host, in a few words: `null`
 * only where the engine is there, can act, the session has a desktop, and macOS has not refused
 * it desktop control permission. An engine that merely answers is not one that works.
 */
function desktopProblem(runtime: DesktopReadinessView): string | null {
  if (SESSIONS[runtime.sessionClass]?.desktop === false) {
    return "No desktop to control";
  }
  if (!runtime.engineAvailable) {
    // A host with no engine names none.
    return runtime.engineName === "" || runtime.engineName === "none" ? "Desktop engine not installed" : "Desktop engine unavailable";
  }
  if (runtime.accessibilityGranted === false) {
    return macosPermissionLabels(runtime).chip;
  }
  return runtime.semanticSupported || runtime.inputSupported ? null : "Desktop engine unavailable";
}

/**
 * ConsensFlow's desktop control on this host, while Computer Use is set to it, and only where
 * something is to be done: what is missing, the host's reason and what to do, and a relaunch
 * where one is needed. Nothing at all where it is ready.
 */
function DesktopReadiness({
  runtime,
  onOpenSettings,
  onOpenScreenRecording,
}: {
  runtime: DesktopReadinessView;
  /** Opens local macOS Privacy & Security settings on explicit click (never on remote hosts). */
  onOpenSettings?: (() => void) | undefined;
  /** Opens local macOS Screen Recording settings on explicit click (never on remote hosts). */
  onOpenScreenRecording?: (() => void) | undefined;
}) {
  const problem = desktopProblem(runtime);
  const optionalScreenshots =
    problem === null && !runtime.relaunchRequired && runtime.sessionClass.startsWith("macos-") && runtime.screenRecordingGranted === false;
  if (problem === null && !runtime.relaunchRequired && !optionalScreenshots) {
    return null;
  }
  const labels = macosPermissionLabels(runtime);
  const canOpenSettings = onOpenSettings !== undefined && runtime.accessibilityGranted === false && runtime.sessionClass.startsWith("macos-");
  const canOpenScreenRecording = onOpenScreenRecording !== undefined && optionalScreenshots;
  return (
    <div className="capability-readiness" data-capability="computerUse">
      {problem !== null ? (
        <div className="capability-readiness-line">
          <span className="capability-chip" data-tone="warn">
            {problem}
          </span>
          {canOpenSettings ? (
            <button type="button" className="quiet-button" onClick={onOpenSettings}>
              {labels.button}
            </button>
          ) : null}
        </div>
      ) : optionalScreenshots ? (
        <div className="capability-readiness-line">
          <span className="capability-chip" data-tone="ok">
            Ready · screenshots optional
          </span>
          {canOpenScreenRecording ? (
            <button type="button" className="quiet-button" onClick={onOpenScreenRecording}>
              Open Screen Recording
            </button>
          ) : null}
        </div>
      ) : null}
      {problem !== null && runtime.reason !== undefined ? <p className="capability-said">{runtime.reason}</p> : null}
      {problem !== null && runtime.remediation !== undefined ? <p className="capability-fix">{runtime.remediation}</p> : null}
      {optionalScreenshots ? (
        <p className="capability-fix">
          Screen Recording is optional (semantic control works without it). Turn on {runtime.responsibleApp ?? "ConsensFlow 4"} in System Settings &gt; Privacy &amp; Security &gt; Screen &amp; System Audio Recording to enable window screenshots, then click Run checks.
        </p>
      ) : null}
      {runtime.relaunchRequired ? (
        <p className="capability-fix">
          <b>Relaunch needed.</b> Quit and reopen {runtime.responsibleApp ?? "ConsensFlow"} on this host for the change to take effect.
        </p>
      ) : null}
    </div>
  );
}

/**
 * The harnesses that keep both of their own integrations because the two come as one, said once
 * over the table: with Switch both where choosing ConsensFlow for both is all it takes, and with
 * no button where a replacement is not ready, which pressing would not put right.
 */
function CoupledNotices({ rows, idle, onSwitchBoth }: { rows: readonly HarnessCapabilityRow[]; idle: boolean; onSwitchBoth: () => void }) {
  const choice = namesOf(rows.filter((row) => row.reason === COUPLED_CHOICE));
  const notReady = namesOf(rows.filter((row) => row.reason === COUPLED_NOT_READY));
  const bundle = (names: readonly string[]) => `${listed(names)} ${names.length === 1 ? "bundles" : "bundle"} Browser Use and Computer Use together and ${names.length === 1 ? "stays" : "stay"} Native until`;
  return (
    <>
      {choice.length > 0 ? (
        <p className="capability-coupled" data-reason={COUPLED_CHOICE} role="status">
          <span>{bundle(choice)} both are set to ConsensFlow.</span>
          <button type="button" className="quiet-button" disabled={!idle} onClick={onSwitchBoth}>
            Switch both
          </button>
        </p>
      ) : null}
      {notReady.length > 0 ? (
        <p className="capability-coupled" data-reason={COUPLED_NOT_READY} role="status">
          <span>{bundle(notReady)} both ConsensFlow replacements are ready and selected.</span>
        </p>
      ) : null}
    </>
  );
}

/**
 * Display-safe config names for native integration sources, without host or project paths.
 * `builtIn` has no config file of its own.
 */
const NATIVE_CONFIG_NAMES: Record<NativeConfigSource, string | null> = {
  builtIn: null,
  claudeJson: ".claude.json",
  claudeProjectConfig: ".claude.json",
  claudeSettingsJson: "settings.json",
  codexConfigToml: "config.toml",
  piMcpJson: "mcp.json",
  agyMcpConfigJson: "mcp_config.json",
  museSettingsJson: "settings.json",
  museEnv: "MUSE_EXPERIMENTAL_CUA",
  devinConfigJson: "config.json",
  grokConfigToml: "config.toml",
};

const configNameOf = (source: NativeConfigSource): string | null =>
  source in NATIVE_CONFIG_NAMES ? NATIVE_CONFIG_NAMES[source] : source;

function switchBehaviorText(source: HarnessNativeSource): string {
  const config = configNameOf(source.configSource);
  switch (source.onSwitchToConsensflow) {
    case "autoDisabled":
      return "Switching to ConsensFlow turns it off automatically at launch.";
    case "autoServiceStripped":
      return "Switching to ConsensFlow strips its browser/desktop trusted services automatically at launch.";
    case "autoDisabledWhenBothConsensFlow":
      return "Switching both Browser Use and Computer Use to ConsensFlow turns it off automatically at launch.";
    case "toolsExcludedServerStarts":
      return "Switching to ConsensFlow excludes its tools automatically at launch (the server still starts passively, unused).";
    case "manualDisableRequired":
      return config
        ? `Switching to ConsensFlow cannot turn it off automatically — disable or remove it in ${config} first.`
        : "Switching to ConsensFlow cannot turn it off automatically.";
    default:
      return "Switching to ConsensFlow turns it off automatically at launch.";
  }
}

function NativeSourceLabel({ source }: { source: HarnessNativeSource }) {
  const config = configNameOf(source.configSource);
  const name = (
    <>
      <code>{source.name}</code>
      {source.classifier && source.classifier !== source.name ? ` (${source.classifier})` : null}
    </>
  );
  const configEl = config ? <code>{config}</code> : null;
  switch (source.kind) {
    case "builtInAvailable":
      return (
        <>
          Built-in {name} — available on demand, not enabled in {configEl ?? "config"}.
        </>
      );
    case "builtInEnabledGlobal":
      return source.configSource === "builtIn" ? (
        <>Built-in {name} (always included).</>
      ) : (
        <>
          Built-in {name} — enabled globally in {configEl ?? "config"}.
        </>
      );
    case "builtInEnabledProject":
      return (
        <>
          Built-in {name} — enabled per-project in {configEl ?? "config"}.
        </>
      );
    case "builtInEnabledEnv":
      return (
        <>
          Built-in {name} — enabled in environment ({configEl ?? <code>MUSE_EXPERIMENTAL_CUA</code>}).
        </>
      );
    case "plugin":
      return (
        <>
          Plugin {name} — enabled in {configEl ?? "config"}.
        </>
      );
    case "personalMcp":
      return (
        <>
          Personal MCP {name} — enabled in {configEl ?? "config"}.
        </>
      );
    default:
      return name;
  }
}

interface NativeTipEntry {
  key: string;
  id: string;
  sources: readonly HarnessNativeSource[];
}

interface NativeTipPosition {
  top: number;
  left: number;
  placement: "above" | "below";
}

interface NativeTipTriggerHandlers {
  tipId: string;
  setRef: (el: HTMLSpanElement | null) => void;
  onEnter: () => void;
  onLeave: () => void;
  onFocus: () => void;
  onBlur: () => void;
  onClick: (target: HTMLSpanElement) => void;
}

const nativeTipKey = (harness: string, capability: CapabilityKind) => `${harness}:${capability}`;
const TOOLTIP_LEAVE_MS = 150;
const TOOLTIP_GAP_PX = 8;
const TOOLTIP_MARGIN_PX = 12;

function computeTipPosition(trigger: HTMLElement, tip: HTMLElement): NativeTipPosition | null {
  const triggerRect = trigger.getBoundingClientRect();
  const scrollBody = trigger.closest(".settings-panel-body");
  if (scrollBody) {
    const scrollRect = scrollBody.getBoundingClientRect();
    if (scrollRect.height > 0 && (triggerRect.bottom < scrollRect.top || triggerRect.top > scrollRect.bottom)) {
      return null;
    }
  }
  const tipRect = tip.getBoundingClientRect();
  const vw = window.innerWidth || 1024;
  const vh = window.innerHeight || 768;
  const dialogRect = trigger.closest("dialog")?.getBoundingClientRect();
  const useDialog = dialogRect !== undefined && dialogRect.width > 0 && dialogRect.height > 0;
  const minLeft = Math.max(TOOLTIP_MARGIN_PX, useDialog ? dialogRect.left + TOOLTIP_MARGIN_PX : TOOLTIP_MARGIN_PX);
  const maxRight = Math.min(vw - TOOLTIP_MARGIN_PX, useDialog ? dialogRect.right - TOOLTIP_MARGIN_PX : vw - TOOLTIP_MARGIN_PX);
  const minTop = Math.max(TOOLTIP_MARGIN_PX, useDialog ? dialogRect.top + TOOLTIP_MARGIN_PX : TOOLTIP_MARGIN_PX);
  const maxBottom = Math.min(vh - TOOLTIP_MARGIN_PX, useDialog ? dialogRect.bottom - TOOLTIP_MARGIN_PX : vh - TOOLTIP_MARGIN_PX);

  const spaceBelow = maxBottom - (triggerRect.bottom + TOOLTIP_GAP_PX);
  const spaceAbove = triggerRect.top - TOOLTIP_GAP_PX - minTop;
  const flipAbove = spaceBelow < tipRect.height && spaceAbove >= spaceBelow;
  const placement: "above" | "below" = flipAbove ? "above" : "below";
  const rawTop = flipAbove ? triggerRect.top - TOOLTIP_GAP_PX - tipRect.height : triggerRect.bottom + TOOLTIP_GAP_PX;
  const top = Math.max(minTop, Math.min(rawTop, Math.max(minTop, maxBottom - tipRect.height)));
  const left = Math.max(minLeft, Math.min(triggerRect.left, Math.max(minLeft, maxRight - tipRect.width)));
  return { top: Math.round(top), left: Math.round(left), placement };
}

/**
 * Manages WCAG 1.4.13 accessible tooltips for Native cells: hoverable (150 ms pointer-leave bridge
 * into the tooltip), focusable, dismissible via capturing `Escape` before `AppSettingsDialog`, and
 * positioned in viewport coordinates outside `.capabilities` and `.capability-table` clipping.
 */
function useNativeTooltips(entries: readonly NativeTipEntry[], suspended: boolean) {
  const [openKey, setOpenKey] = useState<string | null>(null);
  const [position, setPosition] = useState<NativeTipPosition | null>(null);
  const triggerEls = useRef(new Map<string, HTMLElement>());
  const tipEls = useRef(new Map<string, HTMLElement>());
  const hoveredTrigger = useRef<string | null>(null);
  const hoveredTip = useRef<string | null>(null);
  const focusedTrigger = useRef<string | null>(null);
  const leaveTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const clearLeaveTimer = () => {
    if (leaveTimer.current !== null) {
      clearTimeout(leaveTimer.current);
      leaveTimer.current = null;
    }
  };

  const closeNow = () => {
    hoveredTip.current = null;
    clearLeaveTimer();
    setOpenKey(null);
  };

  const scheduleClose = (key: string) => {
    clearLeaveTimer();
    leaveTimer.current = setTimeout(() => {
      leaveTimer.current = null;
      if (hoveredTrigger.current !== key && hoveredTip.current !== key && focusedTrigger.current !== key) {
        setOpenKey((cur) => (cur === key ? null : cur));
      }
    }, TOOLTIP_LEAVE_MS);
  };

  useEffect(() => () => clearLeaveTimer(), []);

  useEffect(() => {
    if (openKey !== null && (suspended || !entries.some((one) => one.key === openKey))) {
      hoveredTip.current = null;
      clearLeaveTimer();
      setOpenKey(null);
    }
  }, [openKey, suspended, entries]);

  useEffect(() => {
    if (openKey === null) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      hoveredTip.current = null;
      clearLeaveTimer();
      setOpenKey(null);
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [openKey]);

  useLayoutEffect(() => {
    if (openKey === null) {
      setPosition(null);
      return;
    }
    const update = () => {
      const trigger = triggerEls.current.get(openKey);
      const tip = tipEls.current.get(openKey);
      if (!trigger || !tip) {
        return;
      }
      const next = computeTipPosition(trigger, tip);
      if (next === null) {
        hoveredTip.current = null;
        clearLeaveTimer();
        setOpenKey(null);
        return;
      }
      setPosition((prev) => (prev && prev.top === next.top && prev.left === next.left && prev.placement === next.placement ? prev : next));
    };
    update();
    window.addEventListener("scroll", update, true);
    window.addEventListener("resize", update);
    return () => {
      window.removeEventListener("scroll", update, true);
      window.removeEventListener("resize", update);
    };
  }, [openKey, entries]);

  const entryMap = new Map(entries.map((one) => [one.key, one]));

  const triggerPropsFor = (row: HarnessCapabilityRow | undefined): NativeTipTriggerHandlers | undefined => {
    if (!row || row.effectiveIntegration !== "native" || !row.nativeSources?.length) {
      return undefined;
    }
    const key = nativeTipKey(row.harness, row.capability);
    const entry = entryMap.get(key);
    if (!entry) {
      return undefined;
    }
    return {
      tipId: entry.id,
      setRef: (el) => {
        if (el) {
          triggerEls.current.set(key, el);
        } else {
          triggerEls.current.delete(key);
        }
      },
      onEnter: () => {
        if (hoveredTip.current !== key) {
          hoveredTip.current = null;
        }
        hoveredTrigger.current = key;
        clearLeaveTimer();
        setOpenKey(key);
      },
      onLeave: () => {
        if (hoveredTrigger.current === key) {
          hoveredTrigger.current = null;
        }
        scheduleClose(key);
      },
      onFocus: () => {
        if (hoveredTip.current !== key) {
          hoveredTip.current = null;
        }
        focusedTrigger.current = key;
        clearLeaveTimer();
        setOpenKey(key);
      },
      onBlur: () => {
        if (focusedTrigger.current === key) {
          focusedTrigger.current = null;
        }
        if (hoveredTrigger.current !== key && hoveredTip.current !== key) {
          clearLeaveTimer();
          setOpenKey((cur) => (cur === key ? null : cur));
        }
      },
      onClick: (target) => {
        if (hoveredTip.current !== key) {
          hoveredTip.current = null;
        }
        target.focus();
        clearLeaveTimer();
        setOpenKey(key);
      },
    };
  };

  const tipPropsFor = (key: string) => ({
    open: openKey === key,
    position: openKey === key ? position : null,
    setRef: (el: HTMLDivElement | null) => {
      if (el) {
        tipEls.current.set(key, el);
      } else {
        tipEls.current.delete(key);
      }
    },
    onEnter: () => {
      hoveredTip.current = key;
      clearLeaveTimer();
    },
    onLeave: () => {
      if (hoveredTip.current === key) {
        hoveredTip.current = null;
      }
      scheduleClose(key);
    },
  });

  return { triggerPropsFor, tipPropsFor, closeNow };
}

/**
 * Tooltip layer for active Native cells, mounted as a direct child of `.settings-panel` outside
 * `.capabilities` and `.capability-table`. Each tooltip is rendered upfront so `aria-describedby`
 * always resolves for assistive technology.
 */
function NativeTooltips({
  entries,
  tipPropsFor,
}: {
  entries: readonly NativeTipEntry[];
  tipPropsFor: (key: string) => {
    open: boolean;
    position: NativeTipPosition | null;
    setRef: (el: HTMLDivElement | null) => void;
    onEnter: () => void;
    onLeave: () => void;
  };
}) {
  if (entries.length === 0) {
    return null;
  }
  return (
    <div className="capability-native-tips">
      {entries.map((entry) => {
        const tip = tipPropsFor(entry.key);
        const switchNotes = entry.sources.map((source) => switchBehaviorText(source));
        const sharedSwitch = new Set(switchNotes).size === 1 ? switchNotes[0] : null;
        const sharedBehavior = sharedSwitch !== null ? entry.sources[0]?.onSwitchToConsensflow : undefined;
        return (
          <div
            key={entry.key}
            ref={tip.setRef}
            id={entry.id}
            role="tooltip"
            className="capability-native-tip"
            data-open={tip.open ? "true" : undefined}
            data-placement={tip.position?.placement}
            style={tip.position ? { top: `${tip.position.top}px`, left: `${tip.position.left}px` } : undefined}
            onPointerEnter={tip.onEnter}
            onMouseEnter={tip.onEnter}
            onPointerLeave={tip.onLeave}
            onMouseLeave={tip.onLeave}
          >
            {entry.sources.length === 1 && entry.sources[0] ? (
              <p className="capability-native-tip-item">
                <span>
                  <NativeSourceLabel source={entry.sources[0]} />
                </span>
              </p>
            ) : (
              <ul role="list" className="capability-native-tip-list">
                {entry.sources.map((source, index) => (
                  <li key={`${source.name}-${source.kind}-${source.configSource}-${index}`} className="capability-native-tip-item">
                    <span>
                      <NativeSourceLabel source={source} />
                    </span>
                    {sharedSwitch === null ? (
                      <span className="capability-native-tip-item-switch" data-behavior={source.onSwitchToConsensflow}>
                        {switchNotes[index]}
                      </span>
                    ) : null}
                  </li>
                ))}
              </ul>
            )}
            {sharedSwitch !== null ? (
              <p className="capability-native-tip-switch" data-behavior={sharedBehavior}>
                {sharedSwitch}
              </p>
            ) : null}
          </div>
        );
      })}
    </div>
  );
}

/**
 * What one harness gets for one capability: the integration, and where it is not what was chosen,
 * why and what to do. Never a mark that it was checked: the checks do not reach every harness
 * alike, so what they covered is said row by row under Details ({@link checkOf}).
 */
function HarnessCell({
  row,
  column,
  tip,
}: {
  row: HarnessCapabilityRow | undefined;
  column: string;
  tip?: NativeTipTriggerHandlers | undefined;
}) {
  const attention = row !== undefined && needsAttention(row);
  const fix = row === undefined ? undefined : fixOf(row);
  return (
    <div role="cell" className="capability-cell" data-capability={row?.capability} data-state={row?.state} data-attention={attention ? "true" : undefined}>
      {/* The column's name again, for where the table is too narrow for columns. */}
      <span className="capability-cell-label" aria-hidden="true">
        {column}
      </span>
      <div className="capability-cell-body">
        {tip ? (
          <span
            ref={tip.setRef}
            className="capability-integration"
            data-integration="native"
            data-has-tip="true"
            tabIndex={0}
            aria-describedby={tip.tipId}
            onPointerEnter={tip.onEnter}
            onMouseEnter={tip.onEnter}
            onPointerLeave={tip.onLeave}
            onMouseLeave={tip.onLeave}
            onFocus={tip.onFocus}
            onBlur={tip.onBlur}
            onClick={(event) => tip.onClick(event.currentTarget)}
          >
            {row ? integrationName(row.effectiveIntegration) : INTEGRATIONS.none}
          </span>
        ) : (
          <span className="capability-integration" data-integration={row?.effectiveIntegration ?? "none"}>
            {row ? integrationName(row.effectiveIntegration) : INTEGRATIONS.none}
          </span>
        )}
        {row?.reason === NO_NATIVE ? <span className="capability-none">none of its own</span> : null}
        {attention ? <p className="capability-problem">{problemOf(row)}</p> : null}
        {fix !== undefined ? <p className="capability-fix">{fix}</p> : null}
      </div>
    </div>
  );
}

/** A row for each harness installed on the host: what it gets for Browser Use and for Computer Use. */
function HarnessTable({
  harnesses,
  triggerPropsFor,
}: {
  harnesses: readonly Harness[];
  triggerPropsFor: (row: HarnessCapabilityRow | undefined) => NativeTipTriggerHandlers | undefined;
}) {
  return (
    <div className="capability-table" role="table" aria-label="What each harness uses">
      <div role="row" className="capability-row capability-head">
        <span role="columnheader">Harness</span>
        {CAPABILITIES.map((capability) => (
          <span key={capability.kind} role="columnheader">
            {capability.column}
          </span>
        ))}
      </div>
      {harnesses.map(([harness, rows]) => (
        <div key={harness} role="row" className="capability-row" data-harness={harness}>
          <div role="rowheader" className="capability-harness">
            {harnessName(harness)}
            {rows.some((row) => row.needsRelaunch) ? (
              <span className="capability-relaunch" title="Its running terminals keep the integration they started with. Relaunch them for the change to reach them.">
                Relaunch needed
              </span>
            ) : null}
          </div>
          {CAPABILITIES.map((capability) => {
            const cellRow = rows.find((row) => row.capability === capability.kind);
            return <HarnessCell key={capability.kind} row={cellRow} column={capability.column} tip={triggerPropsFor(cellRow)} />;
          })}
        </div>
      ))}
    </div>
  );
}

/** What the runtime is pinned to, and what is installed where that differs. */
function pinnedTo(runtime: BrowserRuntimeStatusView): string {
  const other = (installed: string | undefined, pinned: string) => (installed !== undefined && installed !== pinned ? ` (${installed} installed)` : "");
  const playwright = `Playwright ${runtime.pinnedPlaywrightVersion}${other(runtime.installedPlaywrightVersion, runtime.pinnedPlaywrightVersion)}`;
  const chromium =
    runtime.expectedChromiumRevision === undefined ? "" : ` · Chromium ${runtime.expectedChromiumRevision}${other(runtime.installedChromiumRevision, runtime.expectedChromiumRevision)}`;
  return `${playwright}${chromium}`;
}

/**
 * What the host says of a harness that the table does not show: a skipped probe, a server that
 * still starts, servers it could not classify, what stands in a row's way. Each said once, with
 * the harnesses it is said of.
 */
function notesOf(harnesses: readonly Harness[]): Array<{ words: string; of: string }> {
  const notes = new Map<string, HarnessCapabilityRow[]>();
  for (const row of harnesses.flatMap(([, rows]) => rows)) {
    const conflicts = row.detectedConflicts.length > 0 ? `Native conflicts: ${row.detectedConflicts.join(", ")}.` : undefined;
    for (const words of [fixOf(row) === undefined && !isCoupled(row) ? row.remediation : undefined, conflicts]) {
      if (words !== undefined) {
        notes.set(words, [...(notes.get(words) ?? []), row]);
      }
    }
  }
  return [...notes].map(([words, rows]) => ({ words, of: listed(namesOf(rows)) }));
}

/** What the checks came to for a row, by the state the host gives it. */
const CHECKS: Record<HarnessCapabilityState, string> = {
  working: "passed",
  unverified: "not covered",
  enabled: "not checked",
  unavailable: "not available",
  unsupported: "not supported",
};
/** Why the checks did not cover a row, where the host says which of the two it is. */
const NOT_COVERED: Record<string, string> = {
  nativeNotProbed: "a harness's own is never probed",
  surfaceNotProbed: "its launch surface was not probed",
};

/**
 * What the last run of checks came to for one harness and one capability. The probes do not
 * reach every harness alike: a harness's own integration is never probed, and a launch surface
 * only where probing it starts nothing of the person's. A state of a newer host, which this
 * window has no words for, is shown as the host wrote it.
 */
function checkOf(row: HarnessCapabilityRow): string {
  const words = (CHECKS as Record<string, string | undefined>)[row.state] ?? row.state;
  const why = row.state === "unverified" ? NOT_COVERED[row.reason] : undefined;
  return why === undefined ? words : `${words} (${why})`;
}

/**
 * Everything the host found that is not needed to choose: the machine, ConsensFlow's browser
 * runtime and the browser signed-in sessions run in, its desktop control and what macOS grants
 * it, the host's notes on each harness, and the checks: what they test, when they last ran, and
 * what that run came to for each harness. Closed until it is asked for.
 */
function Diagnostics({ view, harnesses, hostLabel, probesId }: { view: HostCapabilitiesView; harnesses: readonly Harness[]; hostLabel: string; probesId: string }) {
  const { browserRuntime: browser, computerRuntime: desktop } = view;
  const notes = notesOf(harnesses);
  const checkedAt = view.verifiedAtMs === undefined ? null : new Date(view.verifiedAtMs);
  const granted = (yes: boolean, otherwise: string) => (yes ? "granted" : otherwise);
  return (
    <details className="capability-diagnostics">
      <summary>Details</summary>
      <dl>
        <div data-diagnostic="host">
          <dt>Host</dt>
          <dd>
            <p>
              {view.hostPlatform} · {view.isHeadless ? "headless, no desktop session" : "desktop session"} · settings revision {view.settings.revision}
            </p>
            {view.authBrowserSupported ? null : <p>Signed-in browsing in a CF4 browser is not supported on this host.</p>}
          </dd>
        </div>
        {browser ? (
          <div data-diagnostic="browser">
            <dt>Browser runtime</dt>
            <dd>
              <p>
                {RUNTIME_STATES[browser.state] ?? browser.state} · {pinnedTo(browser)}
              </p>
              <p>Disposable sessions, which Run checks tests: {browser.disposableVerified ? "passed" : "not passed"}.</p>
              <PersistentBrowserNotice kind={browser.persistentBrowserKind} label={browser.persistentBrowserLabel} notice={browser.persistentBrowserNotice} hostLabel={hostLabel} />
            </dd>
          </div>
        ) : null}
        {desktop ? (
          <div data-diagnostic="desktop">
            <dt>Desktop control</dt>
            <dd>
              {/* A session a newer host names, which this window has no words for, is shown as the host wrote it. */}
              <p>
                {SESSIONS[desktop.sessionClass]?.label ?? desktop.sessionClass} ·{" "}
                {desktop.engineName === "" || desktop.engineName === "none" ? "no engine" : [desktop.engineName, desktop.engineVersion].filter(Boolean).join(" ")}
              </p>
              <p>
                Semantic control {desktop.semanticSupported ? "supported" : "not supported"} · Input {desktop.inputSupported ? "supported" : "not supported"} · Screen images{" "}
                {desktop.imageSupported ? "supported" : "not supported"} · Evidence: {desktop.evidenceLevel}
              </p>
              {desktop.accessibilityGranted !== undefined || desktop.screenRecordingGranted !== undefined ? (
                <p data-diagnostic="permissions">
                  {[
                    desktop.accessibilityGranted === undefined
                      ? null
                      : `${macosPermissionLabels(desktop).diagnostic} ${granted(desktop.accessibilityGranted, "not granted")}`,
                    // Only for reading the screen as an image: its absence takes nothing from semantic control.
                    desktop.screenRecordingGranted === undefined ? null : `Screen Recording ${granted(desktop.screenRecordingGranted, "not granted (optional)")}`,
                  ]
                    .filter(Boolean)
                    .join(" · ")}
                  {desktop.responsibleApp !== undefined ? (
                    <>
                      {" "}
                      · granted to <code>{desktop.responsibleApp}</code>
                    </>
                  ) : null}
                </p>
              ) : null}
            </dd>
          </div>
        ) : null}
        {notes.length > 0 ? (
          <div data-diagnostic="notes">
            <dt>Notes</dt>
            <dd>
              {notes.map((note) => (
                <p key={note.words}>
                  <b>{note.of}:</b> {note.words}
                </p>
              ))}
            </dd>
          </div>
        ) : null}
        <div data-diagnostic="checks">
          <dt>Checks</dt>
          <dd>
            <p id={probesId}>
              Local probes of disposable browser automation, desktop readiness and harness launch surfaces: no model calls, no tab inspection, no OS prompts. What they reach differs by
              harness.
            </p>
            <p>
              {checkedAt ? (
                <>
                  Last run <time dateTime={checkedAt.toISOString()}>{checkedAt.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "medium" })}</time>.
                </>
              ) : (
                "Not run since host start."
              )}
            </p>
            {/* What that run came to, harness by harness: only of a run, and of the choices it was run for. */}
            {checkedAt
              ? harnesses.map(([harness, rows]) => (
                  <p key={harness} data-check={harness}>
                    <b>{harnessName(harness)}:</b>{" "}
                    {CAPABILITIES.flatMap(({ kind, column }) => rows.filter((row) => row.capability === kind).map((row) => `${column} ${checkOf(row)}`)).join(" · ")}
                  </p>
                ))
              : null}
          </dd>
        </div>
      </dl>
    </details>
  );
}

/**
 * Settings → Capabilities: Browser Use, Computer Use and Native Harness Memory for this host.
 * Picking one saves it: the save carries that one choice, and the host answers
 * with what each harness now gets, so the choice shown and the table under it never disagree.
 *
 * Under a choice set to ConsensFlow, what that needs on this host, and only that. For Browser
 * Use: whether ConsensFlow's browser runtime is ready, the host installing it where it is not
 * (asked for at once when the choice is made, said while it runs, offered again as Install or
 * Repair where it is still not right), and the way to the host's CF4 browser. For Computer Use:
 * nothing, unless something is to be done before the desktop can be controlled.
 *
 * Then a row for each harness installed here: what a terminal started now gets for each of the
 * two, a relaunch its running terminals need, and where it does not get what was chosen, why and
 * what to do. A harness that keeps both of its own because the two come as one is said once over
 * the table, with Switch both where that is all it takes.
 *
 * Native memory has its own card and takes effect on the next launch.
 * Everything else the host found is under Details. Run checks runs the host's local probes and
 * brings it all up to date; what they covered, which differs by harness, is said there too and
 * never as a mark on the table.
 *
 * Read when it is first shown (the dialog draws it then, not before).
 */
export function CapabilitiesSection({
  bridge,
  connected = true,
  since,
  browserReach,
  browserAuth,
  onBrowserAuth,
  hostLabel,
  isRemote = false,
  onOpenDesktopPermissionSettings,
  onOpenScreenRecordingSettings,
  onSaid,
  onSaveState,
  onCapabilitiesView,
}: {
  bridge: Bridge;
  /** Whether the host is reached right now. */
  connected?: boolean | undefined;
  /** Advances on reconnect and when host events were missed. */
  since?: number | null | undefined;
  browserReach?: number | null | undefined;
  browserAuth?: BrowserAuthSessionView | null | undefined;
  onBrowserAuth?: ((reach: number, session: BrowserAuthSessionView) => void) | undefined;
  hostLabel: string;
  /** Whether this host is a remote machine (local OS settings buttons must never appear for remote hosts). */
  isRemote?: boolean | undefined;
  /** Override for opening local macOS Privacy & Security settings (defaults to Tauri shell command when local). */
  onOpenDesktopPermissionSettings?: (() => Promise<void>) | undefined;
  /** Override for opening local macOS Screen Recording settings (defaults to Tauri shell command when local). */
  onOpenScreenRecordingSettings?: (() => Promise<void>) | undefined;
  onSaid?: ((words: string) => void) | undefined;
  /** Told of each save: sent, refused, or over. */
  onSaveState?: ((state: SaveState) => void) | undefined;
  /** Told of the capabilities each time the host answers with them: read, saved, checked or installed. */
  onCapabilitiesView?: ((view: HostCapabilitiesView) => void) | undefined;
}) {
  const [view, setView] = useState<HostCapabilitiesView | null>(null);
  /** Why the capabilities could not be read. */
  const [problem, setProblem] = useState<string | null>(null);
  const [asked, setAsked] = useState(0);
  /** What is sent and not answered. One at a time, so the host's answers are shown in the order it gave them. */
  const [busy, setBusy] = useState<Busy | null>(null);
  const busyRef = useRef<Busy | null>(null);
  const installTokenRef = useRef(0);
  const updateBusy = (next: Busy | null) => {
    busyRef.current = next;
    setBusy(next);
  };
  /** What the last save, install or run of checks came to. */
  const [outcome, setOutcome] = useState<{ ok: boolean; words: string } | null>(null);
  const [browserOpen, setBrowserOpen] = useState(false);
  const browserButton = useRef<HTMLButtonElement>(null);
  const probesId = useId();
  const nativeTipPrefix = useId();
  const harnesses = useMemo(() => (view !== null ? byHarness(view.rows) : []), [view]);
  const installed = useMemo(() => harnesses.filter(([, rows]) => rows.some((row) => row.reason !== NOT_INSTALLED)), [harnesses]);
  const nativeTips = useMemo<NativeTipEntry[]>(() => {
    const tips: NativeTipEntry[] = [];
    for (const [harness, rows] of installed) {
      for (const { kind } of CAPABILITIES) {
        const cellRow = rows.find((one) => one.capability === kind);
        if (cellRow?.effectiveIntegration === "native" && cellRow.nativeSources && cellRow.nativeSources.length > 0) {
          tips.push({
            key: nativeTipKey(harness, kind),
            id: `${nativeTipPrefix}-native-${harness}-${kind}`,
            sources: cellRow.nativeSources,
          });
        }
      }
    }
    return tips;
  }, [installed, nativeTipPrefix]);
  const { triggerPropsFor, tipPropsFor } = useNativeTooltips(nativeTips, browserOpen);
  const onCapabilitiesViewRef = useLatest(onCapabilitiesView);
  const lastView = useRef<HostCapabilitiesView | null>(null);
  /** Shows what the host answered, and tells whoever else goes by it. */
  const took = useCallback(
    (answered: HostCapabilitiesView) => {
      // A save confirmation can become misleading when another window changes the choice.
      const previous = lastView.current;
      if (previous && (previous.settings.revision !== answered.settings.revision || previous.nativeMemoryEnabled !== answered.nativeMemoryEnabled)) {
        setOutcome((was) => (was?.ok ? null : was));
      }
      lastView.current = answered;
      setProblem(null);
      setView(answered);
      onCapabilitiesViewRef.current?.(answered);
    },
    [onCapabilitiesViewRef],
  );
  const receiveWatch = useCallback(
    (answer: CapabilitiesAnswer) => {
      if (answer.ok) {
        took(answer.view);
      } else {
        setProblem(answer.why);
      }
    },
    [took],
  );
  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);

  useEffect(() => {
    // Keep the last view during a drop. On the next connection or after missed events,
    // watchCapabilities starts with a fresh read even if we already have a view.
    if (!connected && lastView.current !== null) return;
    setProblem(null);
    return watchCapabilities(bridge, receiveWatch);
  }, [bridge, connected, since, asked, receiveWatch]);
  const readAgain = () => setAsked((n) => n + 1);

  // An install this window is not waiting for: read again until the host says what it came to.
  const hostInstalling = view?.browserRuntime?.state === "provisioning";
  const resting = busy === null;
  useEffect(() => {
    if (!hostInstalling || !resting || !connected) {
      return;
    }
    const timer = setInterval(() => setAsked((n) => n + 1), INSTALL_REREAD_MS);
    return () => clearInterval(timer);
  }, [hostInstalling, resting, connected]);

  // While this window waits for an install it started, poll for live step progress every second.
  const activeInstalling = busy?.act === "install";
  useEffect(() => {
    if (!activeInstalling || !connected) {
      return;
    }
    const token = installTokenRef.current;
    let alive = true;
    let inFlight = false;
    const timer = setInterval(() => {
      if (!alive || inFlight || busyRef.current?.act !== "install" || installTokenRef.current !== token) {
        return;
      }
      inFlight = true;
      void requestCapabilities(bridge, { op: "hostCapabilitiesGet" }).then((answer) => {
        inFlight = false;
        if (!alive || !here.current || busyRef.current?.act !== "install" || installTokenRef.current !== token) {
          return;
        }
        if (answer.ok && answer.view.browserRuntime?.state === "provisioning") {
          took(answer.view);
        }
      });
    }, INSTALL_ACTIVE_REREAD_MS);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, [activeInstalling, connected, bridge, since]);

  // The keyboard goes back to what opened the CF4 browser, once its dialog is gone.
  const browserWasOpen = useRef(false);
  useEffect(() => {
    if (browserWasOpen.current && !browserOpen) {
      browserButton.current?.focus();
    }
    browserWasOpen.current = browserOpen;
  }, [browserOpen]);

  if (view === null) {
    return (
      <div className="settings-panel">
        {problem === null ? (
          <div className="settings-state" role="status">
            <p className="dialog-help">Reading the capabilities of {hostLabel}…</p>
          </div>
        ) : (
          <div className="settings-state">
            <h3>The capabilities could not be read</h3>
            <p className="dialog-refusal" role="alert">
              {problem}
            </p>
            <button type="button" className="quiet-button" onClick={readAgain}>
              Try again
            </button>
          </div>
        )}
      </div>
    );
  }

  /** Has the host install, or repair, ConsensFlow's browser runtime, and shows what it then holds. */
  const install = async () => {
    const token = ++installTokenRef.current;
    updateBusy({ act: "install" });
    setOutcome(null);
    const answer = await requestCapabilities(bridge, { op: "hostBrowserProvision" }, { skip: receiveWatch });
    if (installTokenRef.current === token) {
      installTokenRef.current += 1;
    }
    if (!here.current) {
      return;
    }
    // Refused, or not answered: the host is read for what it now holds. The install may have got
    // part of the way, have ended all the same, or go on without this window.
    const now = answer.ok
      ? answer
      : await requestCapabilities(bridge, { op: "hostCapabilitiesGet" }, { skip: receiveWatch, commit: true });
    if (!here.current) {
      return;
    }
    updateBusy(null);
    if (now.ok) {
      took(now.view);
    }
    const runtime = now.ok ? now.view.browserRuntime : undefined;
    const state = runtime?.state;
    const detail = runtime?.detail?.trim() ? runtime.detail : undefined;
    const readyIncomplete =
      state === "ready" &&
      (runtimeAct(runtime) !== undefined || runtime?.manualPrerequisite !== undefined || detail !== undefined);
    if (state === "ready" && !readyIncomplete) {
      const words = `ConsensFlow browser runtime is ready on ${hostLabel}.`;
      setOutcome({ ok: true, words });
      onSaid?.(words);
    } else if (state === "ready") {
      // The browser works, but an optional component (such as Lighthouse) still failed or needs
      // manual setup: report the failure instead of announcing full readiness.
      const words = !answer.ok
        ? `Could not repair browser runtime: ${answer.why}`
        : detail ?? runtime?.manualPrerequisite ?? `Browser runtime on ${hostLabel} still needs repair.`;
      setOutcome({ ok: false, words });
    } else if (state !== "provisioning") {
      // One still going on is said as that, and read again until it has ended: it has not failed.
      setOutcome({ ok: false, words: `Not installed: ${answer.ok ? `the browser runtime on ${hostLabel} is not ready.` : answer.why}` });
    }
  };

  /** Saves the choices named: the one that was picked, or both for a harness that keeps the two together. */
  const save = async (change: Change) => {
    const changed = CAPABILITIES.filter(({ kind }) => change[kind] !== undefined && change[kind] !== view.settings[kind]);
    const memoryChanged = change.nativeMemoryEnabled !== undefined && change.nativeMemoryEnabled !== view.nativeMemoryEnabled;
    if (busy !== null || !connected || (!memoryChanged && changed.length === 0)) {
      return;
    }
    updateBusy({ act: "save", change });
    setOutcome(null);
    onSaveState?.("saving");
    // Only what is named: a choice left out stays as the host holds it, whoever set it last.
    const answer = await requestCapabilities(
      bridge,
      {
        op: "hostCapabilitiesSet",
        ...(change.browserUse === undefined ? {} : { browser_use: change.browserUse }),
        ...(change.computerUse === undefined ? {} : { computer_use: change.computerUse }),
        ...(change.nativeMemoryEnabled === undefined ? {} : { native_memory_enabled: change.nativeMemoryEnabled }),
      },
      { skip: receiveWatch },
    );
    if (!here.current) {
      return;
    }
    updateBusy(null);
    if (!answer.ok) {
      setOutcome({ ok: false, words: `Not saved: ${answer.why}` });
      onSaveState?.("refused");
      return;
    }
    took(answer.view);
    onSaveState?.("idle");
    const words = memoryChanged
      ? `${MEMORY.title} on ${hostLabel} is now ${memoryMode(answer.view.nativeMemoryEnabled).label}.`
      : changed.map(({ kind, title }) => `${title} on ${hostLabel} is now ${INTEGRATIONS[answer.view.settings[kind]]}.`).join(" ");
    setOutcome({ ok: true, words: `Saved. ${words}` });
    onSaid?.(words);
    // The choice is saved, and Settings may be closed: the runtime it needs is installed by the host meanwhile.
    if (change.browserUse === "consensflow" && answer.view.settings.browserUse === "consensflow" && runtimeAct(answer.view.browserRuntime)) {
      await install();
    }
  };

  /** Has the host run its local probes, and shows what it then holds. */
  const runChecks = async () => {
    if (busy !== null) {
      return;
    }
    updateBusy({ act: "check" });
    setOutcome(null);
    const answer = await requestCapabilities(bridge, { op: "hostCapabilitiesVerify" }, { skip: receiveWatch });
    if (!here.current) {
      return;
    }
    updateBusy(null);
    if (!answer.ok) {
      setOutcome({ ok: false, words: `Checks did not run: ${answer.why}` });
      return;
    }
    took(answer.view);
    const attention = answer.view.rows.filter((row) => row.reason !== NOT_INSTALLED && needsAttention(row)).length;
    setOutcome({ ok: true, words: `Checks complete. ${attention === 0 ? "Nothing needs" : attention === 1 ? "1 needs" : `${attention} need`} attention.` });
  };

  const idle = busy === null && connected;
  const savingMemory = busy?.act === "save" ? busy.change.nativeMemoryEnabled : undefined;
  const installing = busy?.act === "install" || hostInstalling;
  const absent = harnesses.filter((harness) => !installed.includes(harness)).map(([harness]) => harnessName(harness));

  const openLocalSettings = (override: (() => Promise<void>) | undefined, fallback: () => Promise<void>) =>
    !isRemote && (override !== undefined || insideTheShell())
      ? () => {
          const run = override ?? fallback;
          setOutcome(null);
          void run().catch((why: unknown) => {
            if (!here.current) {
              return;
            }
            const words = why instanceof Error ? why.message : String(why);
            setOutcome({ ok: false, words });
          });
        }
      : undefined;

  const openDesktopSettings = openLocalSettings(onOpenDesktopPermissionSettings, openDesktopControlSettings);
  const openScreenRecording = openLocalSettings(onOpenScreenRecordingSettings, openScreenRecordingSettings);

  return (
    <div className="settings-panel">
      <div className="settings-panel-body">
        <div className="capabilities">
          <div className="dialog-header">
            <h3 className="settings-panel-title">Capabilities</h3>
            <p className="dialog-help">Your choices save immediately and apply to every project on this host.</p>
          </div>

          <div className="capability-choices">
            {CAPABILITIES.map((capability) => {
              const saving = busy?.act === "save" ? (busy.change[capability.kind] ?? null) : null;
              const chosen = view.settings[capability.kind] === "consensflow";
              return (
                <CapabilityChoice
                  key={capability.kind}
                  capability={capability}
                  modes={MODES}
                  value={saving ?? view.settings[capability.kind]}
                  saving={saving !== null}
                  locked={!idle}
                  onChoose={(mode) => void save({ [capability.kind]: mode })}
                >
                  {!chosen ? null : capability.kind === "browserUse" ? (
                    <BrowserReadiness
                      runtime={view.browserRuntime}
                      installing={installing}
                      idle={idle}
                      onInstall={() => void install()}
                      openBrowser={
                        view.authBrowserSupported ? (
                          <button ref={browserButton} type="button" className="link-button" onClick={() => setBrowserOpen(true)}>
                            Open CF4 browser
                          </button>
                        ) : null
                      }
                    />
                  ) : view.computerRuntime ? (
                    <DesktopReadiness
                      runtime={view.computerRuntime}
                      onOpenSettings={openDesktopSettings}
                      onOpenScreenRecording={openScreenRecording}
                    />
                  ) : null}
                </CapabilityChoice>
              );
            })}
          </div>

          <CoupledNotices rows={view.rows} idle={idle} onSwitchBoth={() => void save({ browserUse: "consensflow", computerUse: "consensflow" })} />

          {installed.length > 0 ? <HarnessTable harnesses={installed} triggerPropsFor={triggerPropsFor} /> : <p className="dialog-note">{view.rows.length > 0 ? "No harness is installed on this host." : "The host reported no harnesses."}</p>}
          {absent.length > 0 ? <p className="capability-absent">Not installed: {absent.join(", ")}</p> : null}

          <CapabilityChoice
            capability={MEMORY}
            modes={MEMORY_MODES}
            value={memoryMode(savingMemory ?? view.nativeMemoryEnabled).value}
            saving={savingMemory !== undefined}
            locked={!idle}
            onChoose={(mode) => void save({ nativeMemoryEnabled: mode === "native" })}
          >
            <MemoryNotes />
          </CapabilityChoice>

          <Diagnostics view={view} harnesses={installed} hostLabel={hostLabel} probesId={probesId} />
        </div>
      </div>

      <footer className="settings-foot">
        <div className="settings-foot-status">
          {problem !== null ? (
            <p className="dialog-refusal" role="alert">
              Could not refresh capabilities. {problem} <button type="button" className="link-button" onClick={readAgain}>Try again</button>
            </p>
          ) : null}
          {outcome !== null && !outcome.ok ? (
            <p className="dialog-refusal" role="alert">
              {outcome.words}
            </p>
          ) : null}
          {/* There before a save, an install or a run of checks, to be heard when one fills it. */}
          <p className="dialog-note" role="status" data-tone={installing ? "pending" : undefined}>
            {installing ? installingSaid(hostLabel) : outcome?.ok ? outcome.words : null}
          </p>
          {!connected ? <p className="dialog-note">Not connected to the host. Nothing can be saved or checked until it is back.</p> : null}
        </div>
        <div className="settings-foot-actions">
          <button type="button" className="primary-button" aria-describedby={probesId} disabled={!idle || installing} onClick={() => void runChecks()}>
            {busy?.act === "check" ? "Running checks…" : "Run checks"}
          </button>
        </div>
      </footer>

      <NativeTooltips entries={nativeTips} tipPropsFor={tipPropsFor} />

      {browserOpen ? (
        <BrowserAuthDialog
          bridge={bridge}
          hostLabel={hostLabel}
          isHeadless={view.isHeadless}
          reach={browserReach}
          session={browserAuth}
          onSession={onBrowserAuth}
          onSaid={onSaid}
          onClose={() => setBrowserOpen(false)}
        />
      ) : null}
    </div>
  );
}
