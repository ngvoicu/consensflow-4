import { useEffect, useId, useRef, useState } from "react";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { BrowserRuntimeState } from "../../bindings/BrowserRuntimeState";
import type { BrowserRuntimeStatusView } from "../../bindings/BrowserRuntimeStatusView";
import type { CapabilityKind } from "../../bindings/CapabilityKind";
import type { CapabilityMode } from "../../bindings/CapabilityMode";
import type { DesktopReadinessView } from "../../bindings/DesktopReadinessView";
import type { HarnessCapabilityRow } from "../../bindings/HarnessCapabilityRow";
import type { HarnessCapabilityState } from "../../bindings/HarnessCapabilityState";
import type { HarnessEffectiveIntegration } from "../../bindings/HarnessEffectiveIntegration";
import type { HostCapabilitiesView } from "../../bindings/HostCapabilitiesView";
import type { HostRequest } from "../../bindings/HostRequest";
import type { Bridge } from "../../host/bridge";
import { insideTheShell, openDesktopControlSettings, openScreenRecordingSettings } from "../../host/tauriShell";
import { BrowserAuthDialog } from "../browser/BrowserAuthDialog";
import { PersistentBrowserNotice } from "../browser/BrowserAuthPanel";
import { harnessName } from "../words";
import "../../styles/capabilities.css";

/** A settings section's save state, told to the dialog so closing waits for a save in flight. */
export type SaveState = "idle" | "saving" | "refused";

/** The two capabilities a host is set for: what each is called, its column in the table, and what each of its two choices means. */
const CAPABILITIES: ReadonlyArray<{ kind: CapabilityKind; title: string; column: string; means: Record<CapabilityMode, string> }> = [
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
const MODES: readonly CapabilityMode[] = ["native", "consensflow"];
const INTEGRATIONS: Record<HarnessEffectiveIntegration, string> = { native: "Native", consensflow: "ConsensFlow", none: "—" };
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
const NOT_INSTALLED = "harnessNotInstalled";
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
const needsAttention = (row: HarnessCapabilityRow) => row.state === "unavailable" || (row.chosen === "consensflow" && row.effectiveIntegration !== "consensflow");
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
  missingRuntime: "Install runtime",
  missingBrowser: "Install runtime",
  revisionMismatch: "Repair runtime",
  failed: "Repair runtime",
};

/**
 * What would put the runtime right, where the host can do that by itself. Nothing while it is
 * ready or being installed, and nothing while something is to be installed by hand first.
 */
const runtimeAct = (runtime: BrowserRuntimeStatusView | undefined): string | undefined =>
  runtime?.canAutoProvision && runtime.manualPrerequisite === undefined ? RUNTIME_ACTS[runtime.state] : undefined;

const installingSaid = (hostLabel: string) => `Installing ConsensFlow browser runtime on ${hostLabel}…`;

/** While the host installs the runtime for someone else (another window, or this one before it was closed), it is read again this often. */
const INSTALL_REREAD_MS = 3000;

type CapabilitiesRequest = Extract<HostRequest, { op: "hostCapabilitiesGet" | "hostCapabilitiesSet" | "hostCapabilitiesVerify" | "hostBrowserProvision" }>;

/** One capability request: the view the host answers all four with, or why there is none. */
async function tell(bridge: Bridge, request: CapabilitiesRequest): Promise<{ ok: true; view: HostCapabilitiesView } | { ok: false; why: string }> {
  try {
    const answer = await bridge.request(request);
    if (answer.kind === "hostCapabilities") {
      return { ok: true, view: answer.view };
    }
    return { ok: false, why: answer.kind === "error" ? answer.message : `the host answered ${answer.kind}` };
  } catch (error) {
    return { ok: false, why: error instanceof Error ? error.message : String(error) };
  }
}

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

/** "Codex", "Codex and Pi", "Codex, Pi and Devin". */
const listed = (names: readonly string[]) => (names.length < 2 ? names.join("") : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`);
const namesOf = (rows: readonly HarnessCapabilityRow[]) => [...new Set(rows.map((row) => harnessName(row.harness)))];

/** One capability's two choices, side by side, and under them what the choice made needs on this host. Picking one saves it. */
function CapabilityChoice({
  capability,
  value,
  saving,
  locked,
  onChoose,
  children,
}: {
  capability: (typeof CAPABILITIES)[number];
  value: CapabilityMode;
  /** This choice is sent and not answered. */
  saving: boolean;
  /** No pick is taken now. Said, not enforced by the inputs: one made unusable would drop the keyboard. */
  locked: boolean;
  onChoose: (mode: CapabilityMode) => void;
  children?: React.ReactNode;
}) {
  return (
    <fieldset className="capability-choice" data-capability={capability.kind} aria-busy={saving ? "true" : undefined}>
      <legend>{capability.title}</legend>
      <div className="capability-switch">
        {MODES.map((mode) => (
          <label key={mode} className="capability-option" data-selected={value === mode ? "true" : undefined}>
            <input type="radio" name={`capability-${capability.kind}`} value={mode} checked={value === mode} aria-disabled={locked ? "true" : undefined} onChange={() => onChoose(mode)} />
            <span>{INTEGRATIONS[mode]}</span>
          </label>
        ))}
      </div>
      <p className="capability-meaning">{saving ? "Saving…" : capability.means[value]}</p>
      {children}
    </fieldset>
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
  // The host's own words where they tell what the window cannot: why an install failed, what it found of Node.js.
  const means = runtime !== undefined && state === runtime.state && state !== "ready" && (act === undefined || state === "failed") ? runtime.detail : undefined;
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
 * What one harness gets for one capability: the integration, and where it is not what was chosen,
 * why and what to do. Never a mark that it was checked: the checks do not reach every harness
 * alike, so what they covered is said row by row under Details ({@link checkOf}).
 */
function HarnessCell({ row, column }: { row: HarnessCapabilityRow | undefined; column: string }) {
  const attention = row !== undefined && needsAttention(row);
  const fix = row === undefined ? undefined : fixOf(row);
  return (
    <div role="cell" className="capability-cell" data-capability={row?.capability} data-state={row?.state} data-attention={attention ? "true" : undefined}>
      {/* The column's name again, for where the table is too narrow for columns. */}
      <span className="capability-cell-label" aria-hidden="true">
        {column}
      </span>
      <div className="capability-cell-body">
        <span className="capability-integration" data-integration={row?.effectiveIntegration ?? "none"}>
          {row ? integrationName(row.effectiveIntegration) : INTEGRATIONS.none}
        </span>
        {row?.reason === NO_NATIVE ? <span className="capability-none">none of its own</span> : null}
        {attention ? <p className="capability-problem">{problemOf(row)}</p> : null}
        {fix !== undefined ? <p className="capability-fix">{fix}</p> : null}
      </div>
    </div>
  );
}

/** A row for each harness installed on the host: what it gets for Browser Use and for Computer Use. */
function HarnessTable({ harnesses }: { harnesses: readonly Harness[] }) {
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
          {CAPABILITIES.map((capability) => (
            <HarnessCell key={capability.kind} row={rows.find((row) => row.capability === capability.kind)} column={capability.column} />
          ))}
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
 * Settings → Capabilities: how the agents of one host get Browser Use and Computer Use. Two
 * choices and no more, each Native or ConsensFlow, kept on the host for every project and all
 * six harnesses. Picking one saves it: the save carries that one choice, and the host answers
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
 * Everything else the host found is under Details. Run checks runs the host's local probes and
 * brings it all up to date; what they covered, which differs by harness, is said there too and
 * never as a mark on the table.
 *
 * Read when it is first shown (the dialog draws it then, not before). A host too old for it is
 * told so and asked nothing.
 */
export function CapabilitiesSection({
  bridge,
  supported,
  connected = true,
  canBrowserUse = false,
  browserReach,
  browserAuth,
  onBrowserAuth,
  hostLabel,
  isRemote = false,
  onOpenMachineSettings,
  onOpenDesktopPermissionSettings,
  onOpenScreenRecordingSettings,
  onSaid,
  onSaveState,
  onCapabilitiesView,
}: {
  bridge: Bridge;
  /** Whether the host knows capability settings. */
  supported: boolean;
  /** Whether the host is reached right now. */
  connected?: boolean | undefined;
  /** Whether the host keeps a CF4 browser to open. */
  canBrowserUse?: boolean | undefined;
  browserReach?: number | null | undefined;
  browserAuth?: BrowserAuthSessionView | null | undefined;
  onBrowserAuth?: ((reach: number, session: BrowserAuthSessionView) => void) | undefined;
  hostLabel: string;
  /** Whether this host is a remote machine (local OS settings buttons must never appear for remote hosts). */
  isRemote?: boolean | undefined;
  onOpenMachineSettings?: (() => void) | undefined;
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
  const [busy, setBusy] = useState<{ act: "save"; change: Partial<Record<CapabilityKind, CapabilityMode>> } | { act: "check" } | { act: "install" } | null>(null);
  /** What the last save, install or run of checks came to. */
  const [outcome, setOutcome] = useState<{ ok: boolean; words: string } | null>(null);
  const [browserOpen, setBrowserOpen] = useState(false);
  const browserButton = useRef<HTMLButtonElement>(null);
  const probesId = useId();
  /** Shows what the host answered, and tells whoever else goes by it. */
  const took = (answered: HostCapabilitiesView) => {
    setView(answered);
    onCapabilitiesView?.(answered);
  };
  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);

  useEffect(() => {
    if (!supported) {
      return;
    }
    let alive = true;
    setProblem(null);
    void tell(bridge, { op: "hostCapabilitiesGet" }).then((answer) => {
      if (!alive) {
        return;
      }
      if (answer.ok) {
        took(answer.view);
      } else {
        setProblem(answer.why);
      }
    });
    return () => {
      alive = false;
    };
  }, [bridge, supported, asked]);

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

  // The keyboard goes back to what opened the CF4 browser, once its dialog is gone.
  const browserWasOpen = useRef(false);
  useEffect(() => {
    if (browserWasOpen.current && !browserOpen) {
      browserButton.current?.focus();
    }
    browserWasOpen.current = browserOpen;
  }, [browserOpen]);

  if (!supported) {
    return (
      <div className="settings-panel">
        <div className="settings-state">
          <h3>This host is too old for capability settings</h3>
          <p className="dialog-help">
            The host on {hostLabel} does not know Browser Use and Computer Use settings yet. Update it, then open Settings again. Until then each
            harness keeps its own integrations.
          </p>
          {onOpenMachineSettings ? (
            <button type="button" className="quiet-button" onClick={onOpenMachineSettings}>
              Machine settings…
            </button>
          ) : null}
        </div>
      </div>
    );
  }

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
            <button type="button" className="quiet-button" onClick={() => setAsked((n) => n + 1)}>
              Try again
            </button>
          </div>
        )}
      </div>
    );
  }

  /** Has the host install, or repair, ConsensFlow's browser runtime, and shows what it then holds. */
  const install = async () => {
    setBusy({ act: "install" });
    setOutcome(null);
    const answer = await tell(bridge, { op: "hostBrowserProvision" });
    if (!here.current) {
      return;
    }
    // Refused, or not answered: the host is read for what it now holds. The install may have got
    // part of the way, have ended all the same, or go on without this window.
    const now = answer.ok ? answer : await tell(bridge, { op: "hostCapabilitiesGet" });
    if (!here.current) {
      return;
    }
    setBusy(null);
    if (now.ok) {
      took(now.view);
    }
    const state = now.ok ? now.view.browserRuntime?.state : undefined;
    if (state === "ready") {
      const words = `ConsensFlow browser runtime is ready on ${hostLabel}.`;
      setOutcome({ ok: true, words });
      onSaid?.(words);
    } else if (state !== "provisioning") {
      // One still going on is said as that, and read again until it has ended: it has not failed.
      setOutcome({ ok: false, words: `Not installed: ${answer.ok ? `the browser runtime on ${hostLabel} is not ready.` : answer.why}` });
    }
  };

  /** Saves the choices named: the one that was picked, or both for a harness that keeps the two together. */
  const save = async (change: Partial<Record<CapabilityKind, CapabilityMode>>) => {
    const changed = CAPABILITIES.filter(({ kind }) => change[kind] !== undefined && change[kind] !== view.settings[kind]);
    if (busy !== null || !connected || changed.length === 0) {
      return;
    }
    setBusy({ act: "save", change });
    setOutcome(null);
    onSaveState?.("saving");
    // Only what is named: a choice left out stays as the host holds it, whoever set it last.
    const answer = await tell(bridge, {
      op: "hostCapabilitiesSet",
      ...(change.browserUse === undefined ? {} : { browser_use: change.browserUse }),
      ...(change.computerUse === undefined ? {} : { computer_use: change.computerUse }),
    });
    if (!here.current) {
      return;
    }
    setBusy(null);
    if (!answer.ok) {
      setOutcome({ ok: false, words: `Not saved: ${answer.why}` });
      onSaveState?.("refused");
      return;
    }
    took(answer.view);
    onSaveState?.("idle");
    const words = changed.map(({ kind, title }) => `${title} on ${hostLabel} is now ${INTEGRATIONS[answer.view.settings[kind]]}.`).join(" ");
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
    setBusy({ act: "check" });
    setOutcome(null);
    const answer = await tell(bridge, { op: "hostCapabilitiesVerify" });
    if (!here.current) {
      return;
    }
    setBusy(null);
    if (!answer.ok) {
      setOutcome({ ok: false, words: `Checks did not run: ${answer.why}` });
      return;
    }
    took(answer.view);
    const attention = answer.view.rows.filter((row) => row.reason !== NOT_INSTALLED && needsAttention(row)).length;
    setOutcome({ ok: true, words: `Checks complete. ${attention === 0 ? "Nothing needs" : attention === 1 ? "1 needs" : `${attention} need`} attention.` });
  };

  const idle = busy === null && connected;
  const installing = busy?.act === "install" || hostInstalling;
  const harnesses = byHarness(view.rows);
  const installed = harnesses.filter(([, rows]) => rows.some((row) => row.reason !== NOT_INSTALLED));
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
            <p className="dialog-help">How agents on this host get Browser Use and Computer Use. A choice is saved the moment you pick it, for every project.</p>
          </div>

          <div className="capability-choices">
            {CAPABILITIES.map((capability) => {
              const saving = busy?.act === "save" ? (busy.change[capability.kind] ?? null) : null;
              const chosen = view.settings[capability.kind] === "consensflow";
              return (
                <CapabilityChoice
                  key={capability.kind}
                  capability={capability}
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
                        canBrowserUse && view.authBrowserSupported ? (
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

          {installed.length > 0 ? <HarnessTable harnesses={installed} /> : <p className="dialog-note">{view.rows.length > 0 ? "No harness is installed on this host." : "The host reported no harnesses."}</p>}
          {absent.length > 0 ? <p className="capability-absent">Not installed: {absent.join(", ")}</p> : null}

          <Diagnostics view={view} harnesses={installed} hostLabel={hostLabel} probesId={probesId} />
        </div>
      </div>

      <footer className="settings-foot">
        <div className="settings-foot-status">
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

      {browserOpen ? (
        <BrowserAuthDialog
          bridge={bridge}
          hostLabel={hostLabel}
          supported={canBrowserUse}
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
