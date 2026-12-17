import { useEffect, useId, useRef, useState } from "react";
import type { CapabilityKind } from "../../bindings/CapabilityKind";
import type { CapabilityMode } from "../../bindings/CapabilityMode";
import type { HarnessCapabilityRow } from "../../bindings/HarnessCapabilityRow";
import type { HarnessCapabilityState } from "../../bindings/HarnessCapabilityState";
import type { HarnessEffectiveIntegration } from "../../bindings/HarnessEffectiveIntegration";
import type { HostCapabilitiesView } from "../../bindings/HostCapabilitiesView";
import type { HostRequest } from "../../bindings/HostRequest";
import type { Bridge } from "../../host/bridge";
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

type CapabilitiesRequest = Extract<HostRequest, { op: "hostCapabilitiesGet" | "hostCapabilitiesSet" | "hostCapabilitiesVerify" }>;

/** One capability request: the view the host answers all three with, or why there is none. */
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
 * Under the choices, the host's own account of each harness and capability: which integration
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
}) {
  const [view, setView] = useState<HostCapabilitiesView | null>(null);
  /** Why the capabilities could not be read. */
  const [problem, setProblem] = useState<string | null>(null);
  const [asked, setAsked] = useState(0);
  /** What is sent and not answered. One at a time, so the host's answers are shown in the order it gave them. */
  const [busy, setBusy] = useState<{ act: "save"; capability: CapabilityKind; mode: CapabilityMode } | { act: "verify" } | null>(null);
  /** What the last save or Verify came to. */
  const [outcome, setOutcome] = useState<{ ok: boolean; words: string } | null>(null);
  const probesId = useId();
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
        setView(answer.view);
      } else {
        setProblem(answer.why);
      }
    });
    return () => {
      alive = false;
    };
  }, [bridge, supported, asked]);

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
    setView(answer.view);
    onSaveState?.("idle");
    const words = `${titleOf(capability)} on ${hostLabel} is now ${INTEGRATIONS[answer.view.settings[capability]]}.`;
    setOutcome({ ok: true, words: `Saved. ${words}` });
    onSaid?.(words);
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
    setView(answer.view);
    const counted = tally(answer.view.rows);
    setOutcome({ ok: true, words: counted === "" ? "Verified." : `Verified: ${counted}.` });
  };

  const idle = busy === null && connected;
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
          {/* There before a save or a Verify, to be heard when one fills it. */}
          <p className="dialog-note" role="status">
            {outcome?.ok ? outcome.words : null}
          </p>
          {!connected ? <p className="dialog-note">Not connected to the host. Nothing can be saved or verified until it is back.</p> : null}
          <p className="dialog-note capability-verified">
            <span id={probesId}>Local probes only — no model calls, no tab inspection.</span>{" "}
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
          <button type="button" className="primary-button" aria-describedby={probesId} disabled={!idle} onClick={() => void verify()}>
            {busy?.act === "verify" ? "Verifying…" : "Verify"}
          </button>
        </div>
      </footer>
    </div>
  );
}
