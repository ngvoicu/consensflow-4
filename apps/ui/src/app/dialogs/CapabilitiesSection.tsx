import { useEffect, useId, useRef, useState } from "react";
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
import { PersistentBrowserNotice } from "../browser/BrowserAuthPanel";
import { harnessName } from "../words";
import type { SaveState } from "./SpecsDefaultsSection";
import "../../styles/capabilities.css";

/** The two capabilities a host is set for, and what each of the two choices means for it. */
const CAPABILITIES: ReadonlyArray<{ kind: CapabilityKind; title: string; does: string; means: Record<CapabilityMode, string> }> = [
  {
    kind: "browserUse",
    title: "Browser Use",
    does: "Agents open and drive web pages.",
    means: {
      native: "Each harness keeps its own browser tools, as you set them up.",
      consensflow: "ConsensFlow's browser takes over wherever a harness's own can be switched off at launch.",
    },
  },
  {
    kind: "computerUse",
    title: "Computer Use",
    does: "Agents see and control this host's desktop.",
    means: {
      native: "Each harness keeps its own desktop control, as you set it up.",
      consensflow: "ConsensFlow's desktop control takes over wherever a harness's own can be switched off at launch.",
    },
  },
];
const MODES: readonly CapabilityMode[] = ["native", "consensflow"];
const INTEGRATIONS: Record<HarnessEffectiveIntegration, string> = { native: "Native", consensflow: "ConsensFlow", none: "None" };
const titleOf = (kind: CapabilityKind) => CAPABILITIES.find((one) => one.kind === kind)?.title ?? kind;
/** A word of a newer host, which this window has no name for, is shown as the host wrote it. */
const integrationName = (word: HarnessEffectiveIntegration) => (INTEGRATIONS as Record<string, string | undefined>)[word] ?? word;

/** The five states of a row: what each is called, what it means, and the mark that tells it from the others without colour. */
const STATES: ReadonlyArray<{ state: HarnessCapabilityState; label: string; means: string; glyph: readonly string[] }> = [
  { state: "enabled", label: "Enabled", means: "Set for the next terminal. Not probed yet.", glyph: ["M8 3.5a4.5 4.5 0 1 0 0 9a4.5 4.5 0 0 0 0-9Z"] },
  { state: "working", label: "Working", means: "Verify's local probes passed.", glyph: ["M3.5 8.5l3 3l6-7"] },
  {
    state: "unverified",
    label: "Unverified",
    means: "Set, but nothing local and free can prove it works.",
    glyph: ["M5.9 6.1a2.1 2.1 0 1 1 3.3 1.7c-.8.6-1.2 1-1.2 1.9", "M8 12.3h.01"],
  },
  { state: "unavailable", label: "Unavailable", means: "Cannot be used as chosen here. What already works is kept.", glyph: ["M4.5 4.5l7 7", "M11.5 4.5l-7 7"] },
  { state: "unsupported", label: "Unsupported", means: "Not possible on this machine, or with this harness.", glyph: ["M4 8h8"] },
];

/** The host's reason codes in plain words. A reason with no words here is shown as the host wrote it. */
const REASONS: Record<string, string> = {
  harnessNotInstalled: "This harness is not installed on this machine.",
  noNativeIntegration: "This harness has no integration of its own here.",
  noDisplay: "This machine has no display to control.",
  session0: "The host runs outside the signed-in desktop session.",
  osNotSupported: "The harness's own tool does not run on this operating system.",
  nativeNotProbed: "The harness's own integration is on. Nothing local and free can prove it works.",
  nativeCoupled: "This harness cannot switch off one of its own integrations alone, so it keeps both.",
  personalServerNotDisableable: "A server in the harness's own settings cannot be switched off at launch.",
  engineMissing: "ConsensFlow's engine is not installed on this machine.",
  permissionMissing: "ConsensFlow lacks an operating-system permission it needs.",
  browserMissing: "ConsensFlow's browser is not installed on this machine.",
  launchConfigured: "Set for the next terminal. Not verified yet.",
  verified: "Only ConsensFlow's integration is there, and its engine passed.",
  surfaceNotProbed: "ConsensFlow's engine passed. This harness's tools cannot be listed without starting them.",
  nativeDisableFailed: "The harness's own integration could not be switched off, so it is kept.",
  notVerifiedYet: "Not verified since the host started.",
  probePending: "The host has no local probe for this yet.",
};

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

/** What each state means on a host, in a plain sentence. */
const runtimeMeans = (state: BrowserRuntimeState, hostLabel: string): string =>
  ({
    ready: `Installed on ${hostLabel}.`,
    provisioning: `Being installed on ${hostLabel}.`,
    missingRuntime: `Not installed on ${hostLabel} yet.`,
    missingBrowser: `Its browser is not installed on ${hostLabel} yet.`,
    revisionMismatch: `The browser installed on ${hostLabel} is not the revision this runtime is pinned to.`,
    failed: `The last install on ${hostLabel} did not finish.`,
    missingNode: `Node.js is missing or too old on ${hostLabel}.`,
    missingNpm: `npm is missing on ${hostLabel}.`,
  })[state] ?? state;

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

/** Each harness's rows together, the harnesses in the order the host first named them. */
function byHarness(rows: readonly HarnessCapabilityRow[]): Array<[harness: string, rows: HarnessCapabilityRow[]]> {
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

/** How many rows are in each state, in the order the states are listed: "4 working, 2 unverified". */
function tally(rows: readonly HarnessCapabilityRow[]): string {
  return STATES.map(({ state, label }) => [rows.filter((row) => row.state === state).length, label.toLowerCase()] as const)
    .filter(([count]) => count > 0)
    .map(([count, label]) => `${count} ${label}`)
    .join(", ");
}

function StateBadge({ state }: { state: HarnessCapabilityState }) {
  const known = STATES.find((one) => one.state === state);
  return (
    <span className="capability-state" data-state={state}>
      <svg className="capability-glyph" viewBox="0 0 16 16" aria-hidden="true">
        {known?.glyph.map((d) => (
          <path key={d} d={d} />
        ))}
      </svg>
      {known?.label ?? state}
    </span>
  );
}

/** One capability's two choices, side by side. Picking one saves it. */
function CapabilityChoice({
  capability,
  value,
  saving,
  locked,
  onChoose,
}: {
  capability: (typeof CAPABILITIES)[number];
  value: CapabilityMode;
  /** This choice is sent and not answered. */
  saving: boolean;
  /** No pick is taken now. Said, not enforced by the inputs: one made unusable would drop the keyboard. */
  locked: boolean;
  onChoose: (mode: CapabilityMode) => void;
}) {
  return (
    <fieldset className="capability-choice" data-capability={capability.kind} aria-busy={saving ? "true" : undefined}>
      <legend>{capability.title}</legend>
      <p className="dialog-help">{capability.does}</p>
      <div className="capability-switch">
        {MODES.map((mode) => (
          <label key={mode} className="capability-option" data-selected={value === mode ? "true" : undefined}>
            <input type="radio" name={`capability-${capability.kind}`} value={mode} checked={value === mode} aria-disabled={locked ? "true" : undefined} onChange={() => onChoose(mode)} />
            <span>{INTEGRATIONS[mode]}</span>
          </label>
        ))}
      </div>
      <p className="capability-meaning">{saving ? "Saving…" : capability.means[value]}</p>
    </fieldset>
  );
}

/** What the runtime is pinned to, and what is installed where that differs. */
function pinnedTo(runtime: BrowserRuntimeStatusView): string {
  const other = (installed: string | undefined, pinned: string) => (installed !== undefined && installed !== pinned ? ` (${installed} installed)` : "");
  const playwright = `Playwright ${runtime.pinnedPlaywrightVersion}${other(runtime.installedPlaywrightVersion, runtime.pinnedPlaywrightVersion)}`;
  const chromium =
    runtime.expectedChromiumRevision === undefined ? "" : ` · Chromium ${runtime.expectedChromiumRevision}${other(runtime.installedChromiumRevision, runtime.expectedChromiumRevision)}`;
  return `Pinned to ${playwright}${chromium}`;
}

/**
 * ConsensFlow's browser on this host, in three lines that are kept apart: the automation runtime
 * the host installs by itself, the disposable sessions Verify checks, and the browser signed-in
 * sessions run in, which Verify does not touch. Where the runtime can be put right from here, the
 * one button that asks the host to.
 */
function BrowserRuntimeSummary({
  runtime,
  chosen,
  installing,
  idle,
  hostLabel,
  onInstall,
}: {
  runtime: BrowserRuntimeStatusView;
  /** Whether Browser Use is set to ConsensFlow: only then does a runtime that is not ready stand in the way. */
  chosen: boolean;
  /** The runtime is being installed now, for this window or another. */
  installing: boolean;
  /** Whether anything can be asked of the host now. */
  idle: boolean;
  hostLabel: string;
  onInstall: () => void;
}) {
  const titleId = useId();
  const state = installing ? "provisioning" : runtime.state;
  // The window's words where it offers to put the state right itself, or has just asked the host to. The host's own
  // where they tell what the window cannot: why an install failed, what it found of Node.js, why nothing can be done from here.
  const offered = runtimeAct(runtime) !== undefined && runtime.state !== "failed";
  const means = (state === runtime.state && !offered ? runtime.detail : undefined) ?? runtimeMeans(state, hostLabel);
  const act = chosen ? runtimeAct(runtime) : undefined;
  const tone = state === "ready" ? "ok" : state === "provisioning" ? "busy" : !chosen ? undefined : state === "failed" ? "danger" : "warn";
  return (
    <section className="capability-runtime" aria-labelledby={titleId}>
      <div className="capability-runtime-head">
        <h4 id={titleId}>ConsensFlow browser</h4>
        {act ? (
          <button type="button" className="quiet-button" disabled={!idle} onClick={onInstall}>
            {installing ? "Installing…" : act}
          </button>
        ) : null}
      </div>
      <dl className="capability-runtime-facts">
        <div>
          <dt>Automation runtime</dt>
          <dd>
            <p>
              <span className="capability-runtime-state" data-state={state} data-tone={tone}>
                {RUNTIME_STATES[state] ?? state}
              </span>{" "}
              <span className="capability-runtime-means">{means}</span>
              {!chosen && !installing && runtimeAct(runtime) ? " ConsensFlow installs what is needed when you choose ConsensFlow for Browser Use." : null}
            </p>
            {installing ? <span className="capability-progress" aria-hidden="true" /> : null}
            {runtime.manualPrerequisite !== undefined ? (
              <p className="capability-prerequisite">
                <b>What to do on {hostLabel}:</b> {runtime.manualPrerequisite}
              </p>
            ) : null}
            <p className="capability-runtime-pinned">{pinnedTo(runtime)}</p>
          </dd>
        </div>
        <div>
          <dt>Disposable sessions</dt>
          <dd>
            <p>
              <span className="capability-runtime-state" data-tone={runtime.disposableVerified ? "ok" : undefined}>
                {runtime.disposableVerified ? "Verified" : "Not verified"}
              </span>{" "}
              Isolated browsers ConsensFlow starts and throws away. Checked by Verify.
            </p>
          </dd>
        </div>
        <div>
          <dt>Signed-in browsing</dt>
          <dd>
            <PersistentBrowserNotice kind={runtime.persistentBrowserKind} label={runtime.persistentBrowserLabel} notice={runtime.persistentBrowserNotice} hostLabel={hostLabel} />
            <p className="capability-runtime-note">
              Not checked by Verify: signed-in browsing relies on this browser and on {hostLabel}'s OS credential storage (Keychain / secret service).
            </p>
          </dd>
        </div>
      </dl>
    </section>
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

const ENGINE_STATES = { ready: "Ready", notInstalled: "Not installed", unavailable: "Unavailable" } as const;

/**
 * Whether ConsensFlow's desktop engine can be used on this host. Ready only where it is there, can
 * act, the session has a desktop, and macOS has not refused it Accessibility: an engine that
 * merely answers is not one that works.
 */
function engineState(runtime: DesktopReadinessView): keyof typeof ENGINE_STATES {
  if (!runtime.engineAvailable) {
    // A host with no engine names none.
    return runtime.engineName === "" || runtime.engineName === "none" ? "notInstalled" : "unavailable";
  }
  const canAct = (runtime.semanticSupported || runtime.inputSupported) && runtime.accessibilityGranted !== false;
  return canAct && SESSIONS[runtime.sessionClass]?.desktop !== false ? "ready" : "unavailable";
}

/**
 * ConsensFlow's desktop control on this host, as its local probe found it: the session there is
 * to control, the engine, and on macOS the two permissions, kept apart. Accessibility is what
 * semantic control needs; Screen Recording is only for reading the screen as an image, and its
 * absence takes nothing from the rest. Nothing here asks the OS for anything.
 */
function ComputerRuntimeSummary({
  runtime,
  chosen,
  hostLabel,
}: {
  runtime: DesktopReadinessView;
  /** Whether Computer Use is set to ConsensFlow: only then does what is missing stand in the way. */
  chosen: boolean;
  hostLabel: string;
}) {
  const titleId = useId();
  const session = SESSIONS[runtime.sessionClass];
  const engine = engineState(runtime);
  const missing = chosen ? "warn" : undefined;
  const named = runtime.engineName !== "" && runtime.engineName !== "none";
  const supports = (
    [
      ["Semantic control", runtime.semanticSupported],
      ["Input", runtime.inputSupported],
      ["Screen images", runtime.imageSupported],
    ] as const
  ).map(([what, supported]) => `${what} ${supported ? "supported" : "not supported"}`);
  const { accessibilityGranted: accessibility, screenRecordingGranted: screenRecording } = runtime;
  return (
    <section className="capability-runtime" aria-labelledby={titleId}>
      <div className="capability-runtime-head">
        <h4 id={titleId}>ConsensFlow desktop</h4>
      </div>
      <dl className="capability-runtime-facts">
        <div>
          <dt>Session</dt>
          <dd>
            <p>
              {session ? (
                <span className="capability-runtime-state" data-tone={session.desktop ? "ok" : missing}>
                  {session.desktop ? "Interactive" : "No desktop"}
                </span>
              ) : null}{" "}
              {/* A session a newer host names, which this window has no words for, is shown as the host wrote it. */}
              {session?.label ?? runtime.sessionClass}
            </p>
          </dd>
        </div>
        <div>
          <dt>Desktop engine</dt>
          <dd>
            <p>
              <span className="capability-runtime-state" data-state={engine} data-tone={engine === "ready" ? "ok" : missing}>
                {ENGINE_STATES[engine]}
              </span>{" "}
              {named ? `${runtime.engineName}${runtime.engineVersion === undefined ? "" : ` ${runtime.engineVersion}`}` : null}
            </p>
            {runtime.reason !== undefined ? <p className="capability-runtime-means">{runtime.reason}</p> : null}
            {runtime.remediation !== undefined ? (
              <p className="capability-prerequisite">
                <b>What to do on {hostLabel}:</b> {runtime.remediation}
              </p>
            ) : null}
            {runtime.relaunchRequired ? (
              <p className="capability-prerequisite">
                <b>Relaunch needed.</b> Quit and reopen {runtime.responsibleApp ?? "ConsensFlow"} on {hostLabel} for the change to take effect.
              </p>
            ) : null}
            <p className="capability-runtime-pinned">
              {supports.join(" · ")} · Evidence: {runtime.evidenceLevel}
            </p>
          </dd>
        </div>
        {accessibility !== undefined || screenRecording !== undefined ? (
          <div>
            <dt>Permissions</dt>
            <dd>
              {accessibility !== undefined ? (
                <p>
                  <span className="capability-runtime-state" data-permission="accessibility" data-tone={accessibility ? "ok" : missing}>
                    {accessibility ? "Granted" : "Not granted"}
                  </span>{" "}
                  Accessibility: reading and pressing controls by what they are (semantic control).
                </p>
              ) : null}
              {screenRecording !== undefined ? (
                <p>
                  {/* Optional: its absence is never a warning. */}
                  <span className="capability-runtime-state" data-permission="screenRecording" data-tone={screenRecording ? "ok" : undefined}>
                    {screenRecording ? "Granted" : "Not granted (optional)"}
                  </span>{" "}
                  Screen Recording: only for reading the screen as an image.
                </p>
              ) : null}
              {accessibility === true && screenRecording === false ? (
                <p className="capability-runtime-note">Semantic Accessibility control works without Screen Recording.</p>
              ) : null}
              {runtime.responsibleApp !== undefined ? (
                <p className="capability-runtime-note">
                  macOS grants these to <code>{runtime.responsibleApp}</code>, the app responsible for ConsensFlow's host on {hostLabel}.
                </p>
              ) : null}
            </dd>
          </div>
        ) : null}
      </dl>
    </section>
  );
}

function StatusTable({ rows }: { rows: readonly HarnessCapabilityRow[] }) {
  return (
    // Reached by keyboard, to be scrolled sideways where the dialog is narrow.
    <div className="capability-table-wrap" role="region" aria-labelledby="capability-status-title" tabIndex={0}>
      <table className="capability-table">
        <thead>
          <tr>
            <th scope="col">Harness</th>
            <th scope="col">Capability</th>
            <th scope="col">Integration</th>
            <th scope="col">Machine</th>
            <th scope="col">Status</th>
            <th scope="col">Details</th>
          </tr>
        </thead>
        {byHarness(rows).map(([harness, group]) => (
          <tbody key={harness}>
            {group.map((row, at) => (
              <tr key={row.capability} data-harness={harness} data-capability={row.capability} data-state={row.state}>
                {at === 0 ? (
                  <th scope="rowgroup" rowSpan={group.length}>
                    {harnessName(harness)}
                  </th>
                ) : null}
                <td>{titleOf(row.capability)}</td>
                <td>
                  <span className="capability-integration" data-integration={row.effectiveIntegration}>
                    {integrationName(row.effectiveIntegration)}
                  </span>
                  {/* Never switched silently: where a terminal gets something other than what was chosen, both are said. */}
                  {row.effectiveIntegration !== row.chosen ? <span className="capability-instead">{integrationName(row.chosen)} chosen</span> : null}
                </td>
                <td className="capability-machine">{row.machineLabel}</td>
                <td>
                  <StateBadge state={row.state} />
                  {row.needsRelaunch ? <span className="capability-relaunch">Relaunch needed</span> : null}
                </td>
                <td className="capability-details">
                  <p title={row.reason}>{REASONS[row.reason] ?? row.reason}</p>
                  {row.remediation ? (
                    <p className="capability-remedy">
                      <b>What to do:</b> {row.remediation}
                    </p>
                  ) : null}
                  {row.detectedConflicts.length > 0 ? (
                    <p className="capability-conflicts">
                      <b>Native conflicts:</b>{" "}
                      {row.detectedConflicts.map((conflict) => (
                        <code key={conflict}>{conflict}</code>
                      ))}
                    </p>
                  ) : null}
                </td>
              </tr>
            ))}
          </tbody>
        ))}
      </table>
    </div>
  );
}

/**
 * Settings → Capabilities: how the agents of one host get Browser Use and Computer Use. Two
 * choices and no more, each Native or ConsensFlow, kept on the host for every project and all
 * six harnesses. Picking one saves it: the save carries that one choice, and the host answers
 * with the table as it now is, so the choice shown and the table under it never disagree.
 *
 * Choosing ConsensFlow for Browser Use also has the host install ConsensFlow's browser runtime,
 * where it is not there and the host can install it by itself: asked for at once, said while it
 * runs, and offered again as Install or Repair where it is still not right. What must be
 * installed by hand first is said in the host's words, and nothing is started.
 *
 * Then what the host's local probes found of ConsensFlow's own two runtimes, the browser and the
 * desktop, each in a card of its own. Neither is a third choice: there is no engine to pick.
 *
 * Under them, the host's own account of each harness and capability: which integration
 * a terminal started now gets, on which machine, whether it is usable and why, and what to do
 * where it is not. One Verify runs the host's local probes and brings the table up to date.
 *
 * Read when it is first shown (the dialog draws it then, not before). A host too old for it is
 * told so and asked nothing.
 */
export function CapabilitiesSection({
  bridge,
  supported,
  connected = true,
  hostLabel,
  onOpenMachineSettings,
  onSaid,
  onSaveState,
  onCapabilitiesView,
}: {
  bridge: Bridge;
  /** Whether the host knows capability settings. */
  supported: boolean;
  /** Whether the host is reached right now. */
  connected?: boolean | undefined;
  hostLabel: string;
  onOpenMachineSettings?: (() => void) | undefined;
  onSaid?: ((words: string) => void) | undefined;
  /** Told of each save: sent, refused, or over. */
  onSaveState?: ((state: SaveState) => void) | undefined;
  /** Told of the capabilities each time the host answers with them: read, saved, verified or installed. */
  onCapabilitiesView?: ((view: HostCapabilitiesView) => void) | undefined;
}) {
  const [view, setView] = useState<HostCapabilitiesView | null>(null);
  /** Why the capabilities could not be read. */
  const [problem, setProblem] = useState<string | null>(null);
  const [asked, setAsked] = useState(0);
  /** What is sent and not answered. One at a time, so the host's answers are shown in the order it gave them. */
  const [busy, setBusy] = useState<{ act: "save"; capability: CapabilityKind; mode: CapabilityMode } | { act: "verify" } | { act: "install" } | null>(null);
  /** What the last save, install or Verify came to. */
  const [outcome, setOutcome] = useState<{ ok: boolean; words: string } | null>(null);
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

  const choose = async (capability: CapabilityKind, mode: CapabilityMode) => {
    if (busy !== null || !connected || view.settings[capability] === mode) {
      return;
    }
    setBusy({ act: "save", capability, mode });
    setOutcome(null);
    onSaveState?.("saving");
    // The one choice that changed: the other stays as the host holds it, whoever set it last.
    const answer = await tell(bridge, capability === "browserUse" ? { op: "hostCapabilitiesSet", browser_use: mode } : { op: "hostCapabilitiesSet", computer_use: mode });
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
    const words = `${titleOf(capability)} on ${hostLabel} is now ${INTEGRATIONS[answer.view.settings[capability]]}.`;
    setOutcome({ ok: true, words: `Saved. ${words}` });
    onSaid?.(words);
    // The choice is saved, and Settings may be closed: the runtime it needs is installed by the host meanwhile.
    if (capability === "browserUse" && answer.view.settings.browserUse === "consensflow" && runtimeAct(answer.view.browserRuntime)) {
      await install();
    }
  };

  const verify = async () => {
    if (busy !== null) {
      return;
    }
    setBusy({ act: "verify" });
    setOutcome(null);
    const answer = await tell(bridge, { op: "hostCapabilitiesVerify" });
    if (!here.current) {
      return;
    }
    setBusy(null);
    if (!answer.ok) {
      setOutcome({ ok: false, words: `Not verified: ${answer.why}` });
      return;
    }
    took(answer.view);
    const counted = tally(answer.view.rows);
    setOutcome({ ok: true, words: counted === "" ? "Verified." : `Verified: ${counted}.` });
  };

  const idle = busy === null && connected;
  const installing = busy?.act === "install" || hostInstalling;
  const relaunching = [...new Set(view.rows.filter((row) => row.needsRelaunch).map((row) => harnessName(row.harness)))];
  const verifiedAt = view.verifiedAtMs === undefined ? null : new Date(view.verifiedAtMs);

  return (
    <div className="settings-panel">
      <div className="settings-panel-body">
        <div className="capabilities">
          <div className="dialog-header">
            <h3 className="settings-panel-title">Capabilities</h3>
            <p className="dialog-help">
              How agents on {hostLabel} get Browser Use and Computer Use. Each choice is saved on this host the moment you pick it, for every project
              and all six harnesses. Both start as Native.
            </p>
          </div>

          <ul className="capability-facts" aria-label="This host">
            <li>
              <span>Platform</span> {view.hostPlatform}
            </li>
            <li data-tone={view.isHeadless ? "warn" : undefined}>{view.isHeadless ? "Headless: no desktop session" : "Desktop session"}</li>
            <li data-tone={view.authBrowserSupported ? undefined : "warn"}>
              {view.authBrowserSupported ? "Signed-in CF4 browser supported" : "Signed-in CF4 browser not supported"}
            </li>
            <li>
              <span>Revision</span> {view.settings.revision}
            </li>
          </ul>

          <div className="capability-choices">
            {CAPABILITIES.map((capability) => {
              const saving = busy?.act === "save" && busy.capability === capability.kind ? busy.mode : null;
              return (
                <CapabilityChoice
                  key={capability.kind}
                  capability={capability}
                  value={saving ?? view.settings[capability.kind]}
                  saving={saving !== null}
                  locked={!idle}
                  onChoose={(mode) => void choose(capability.kind, mode)}
                />
              );
            })}
          </div>

          {view.browserRuntime ? (
            <BrowserRuntimeSummary
              runtime={view.browserRuntime}
              chosen={view.settings.browserUse === "consensflow"}
              installing={installing}
              idle={idle}
              hostLabel={hostLabel}
              onInstall={() => void install()}
            />
          ) : null}

          {view.computerRuntime ? (
            <ComputerRuntimeSummary runtime={view.computerRuntime} chosen={view.settings.computerUse === "consensflow"} hostLabel={hostLabel} />
          ) : null}

          {relaunching.length > 0 ? (
            <p className="capability-relaunch-note" role="status">
              <strong>Relaunch needed.</strong> Running terminals keep the integration they started with. Relaunch the {listed(relaunching)} terminals
              for the change to reach them.
            </p>
          ) : null}

          <section className="capability-status" aria-labelledby="capability-status-title">
            <div className="dialog-header">
              <h4 id="capability-status-title">Status by harness</h4>
              <p className="dialog-help">What a terminal started now gets, on which machine, and whether it is usable.</p>
            </div>
            {view.rows.length > 0 ? <StatusTable rows={view.rows} /> : <p className="dialog-note">The host reported no harnesses.</p>}
            <dl className="capability-legend">
              {STATES.map((one) => (
                <div key={one.state}>
                  <dt>
                    <StateBadge state={one.state} />
                  </dt>
                  <dd>{one.means}</dd>
                </div>
              ))}
            </dl>
          </section>
        </div>
      </div>

      <footer className="settings-foot">
        <div className="settings-foot-status">
          {outcome !== null && !outcome.ok ? (
            <p className="dialog-refusal" role="alert">
              {outcome.words}
            </p>
          ) : null}
          {/* There before a save, an install or a Verify, to be heard when one fills it. */}
          <p className="dialog-note" role="status" data-tone={installing ? "pending" : undefined}>
            {installing ? installingSaid(hostLabel) : outcome?.ok ? outcome.words : null}
          </p>
          {!connected ? <p className="dialog-note">Not connected to the host. Nothing can be saved or verified until it is back.</p> : null}
          <p className="dialog-note capability-verified">
            <span id={probesId}>
              Verify checks disposable browser automation, desktop readiness and harness launch surfaces. Local probes only — no model calls, no tab
              inspection, no OS prompts.
            </span>{" "}
            {verifiedAt ? (
              <span>
                Last verified <time dateTime={verifiedAt.toISOString()}>{verifiedAt.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "medium" })}</time>.
              </span>
            ) : (
              <span>Not verified since host start.</span>
            )}
          </p>
        </div>
        <div className="settings-foot-actions">
          <button type="button" className="primary-button" aria-describedby={probesId} disabled={!idle || installing} onClick={() => void verify()}>
            {busy?.act === "verify" ? "Verifying…" : "Verify"}
          </button>
        </div>
      </footer>
    </div>
  );
}
