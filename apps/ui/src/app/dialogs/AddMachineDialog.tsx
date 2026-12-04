// Add Machine wizard: probes SSH target, surfaces interactive host-key / passphrase prompts,
// runs 4-stage Install A bootstrap with live progress, and saves the remote profile (`RM-11`, `RM-14`).

import { useState } from "react";
import type { HarnessView } from "../../bindings/HarnessView";
import {
  type BootstrapProgress,
  type InstallMachineOutcome,
  type MachineProfile,
  type MachineRunMode,
  type MachinesApi,
  needsSshPrompt,
  osBadge,
  type RemoteProbe,
} from "../../host/machines";
import { Dialog } from "../parts";
import { harnessName } from "../words";

interface StageState {
  installed: string | null;
  running: string | null;
  boardReady: string | null;
  harnesses: HarnessView[] | null;
}

function readinessLabel(readiness: HarnessView["readiness"]): string {
  switch (readiness) {
    case "ready":
      return "Ready";
    case "needs-login":
      return "Needs sign-in";
    case "needs-logged-in-user":
      return "Needs logged-in desktop session";
    default:
      return "Unknown";
  }
}

export function AddMachineDialog({
  machines,
  onAdded,
  onClose,
}: {
  machines: MachinesApi;
  /** Called when a machine is saved and the user chooses to switch to it (or close). */
  onAdded: (profile: MachineProfile, switchNow: boolean) => void;
  onClose: () => void;
}) {
  const [sshTarget, setSshTarget] = useState("");
  const [label, setLabel] = useState("");
  const [runMode, setRunMode] = useState<MachineRunMode>("user");
  const [askpassReply, setAskpassReply] = useState("");
  const [promptKind, setPromptKind] = useState<"hostKey" | "passphrase" | null>(null);
  const [probe, setProbe] = useState<RemoteProbe | null>(null);
  const [busy, setBusy] = useState<"probe" | "install" | "register" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [stages, setStages] = useState<StageState>({
    installed: null,
    running: null,
    boardReady: null,
    harnesses: null,
  });
  const [done, setDone] = useState<InstallMachineOutcome | null>(null);

  const targetTrimmed = sshTarget.trim();
  const effectiveLabel = label.trim() || targetTrimmed;

  const handleError = (err: unknown) => {
    const msg = err instanceof Error ? err.message : String(err);
    setError(msg);
    const kind = needsSshPrompt(msg);
    if (kind !== null) {
      setPromptKind(kind);
    }
  };

  const runProbe = async () => {
    if (!targetTrimmed) {
      return;
    }
    setBusy("probe");
    setError(null);
    try {
      const result = await machines.probe(targetTrimmed, askpassReply.trim() || undefined);
      setProbe(result);
      setPromptKind(null);
      setAskpassReply("");
    } catch (err) {
      handleError(err);
    } finally {
      setBusy(null);
    }
  };

  const runInstall = async () => {
    if (!targetTrimmed) {
      return;
    }
    setBusy("install");
    setError(null);
    setStages({ installed: null, running: null, boardReady: null, harnesses: null });
    try {
      const outcome = await machines.install(
        {
          label: effectiveLabel,
          sshTarget: targetTrimmed,
          runMode,
          askpassReply: askpassReply.trim() || undefined,
        },
        (step: BootstrapProgress) => {
          if (step.stage === "probed") {
            setProbe(step.probe);
          } else if (step.stage === "installed") {
            setStages((prev) => ({
              ...prev,
              installed: `${step.version} (${step.target})`,
            }));
          } else if (step.stage === "running") {
            setStages((prev) => ({
              ...prev,
              running: step.mode === "boot" ? "Boot service active" : "User background service active",
            }));
          } else if (step.stage === "boardReady") {
            setStages((prev) => ({
              ...prev,
              boardReady: `Host ${step.host_version} · ${step.projects_count} project(s)`,
            }));
          } else if (step.stage === "harnessesReady") {
            setStages((prev) => ({
              ...prev,
              harnesses: step.harnesses,
            }));
          }
        },
      );
      setPromptKind(null);
      setAskpassReply("");
      setDone(outcome);
    } catch (err) {
      handleError(err);
    } finally {
      setBusy(null);
    }
  };

  const runRegisterExisting = async () => {
    if (!targetTrimmed) {
      return;
    }
    setBusy("register");
    setError(null);
    try {
      const profile = await machines.registerExisting({
        label: effectiveLabel,
        sshTarget: targetTrimmed,
        runMode,
        probe: probe ?? undefined,
      });
      onAdded(profile, true);
      onClose();
    } catch (err) {
      handleError(err);
    } finally {
      setBusy(null);
    }
  };

  return (
    <Dialog labelledBy="add-machine-title" onClose={onClose}>
      <div className="dialog-form add-machine-dialog">
        <h2 id="add-machine-title">Add remote machine</h2>
        <p className="dialog-help">
          Connect over SSH to run an entire project, its SQLite board, and all agent terminals on another Mac, Windows, or Linux machine. No ports are opened on the network.
        </p>

        {done ? (
          <>
            <div className="machine-stage-list" role="status">
              <div className="machine-stage" data-done="true">
                <strong>1. Installed</strong>
                <span>{done.report.installedVersion} ({done.report.probe.target ?? `${done.report.probe.os}/${done.report.probe.arch}`})</span>
              </div>
              <div className="machine-stage" data-done="true">
                <strong>2. Running</strong>
                <span>{runMode === "boot" ? "Unattended boot service" : "User background service"}</span>
              </div>
              <div className="machine-stage" data-done="true">
                <strong>3. Board ready</strong>
                <span>Host {done.report.hostVersion} · {done.report.projectsCount} project(s)</span>
              </div>
              <div className="machine-stage" data-done="true">
                <strong>4. Harnesses</strong>
                <span>{done.report.harnesses.filter((h) => h.installed).length} installed</span>
              </div>
            </div>

            {done.report.harnesses.length > 0 ? (
              <ul className="machine-harness-list" aria-label="Remote harnesses">
                {done.report.harnesses.map((h) => (
                  <li key={h.id} className="machine-harness-row">
                    <span className="machine-harness-name">{harnessName(h.id)}</span>
                    <span className="machine-harness-state" data-tone={h.installed && h.readiness === "ready" ? "ok" : "warn"}>
                      {h.installed ? readinessLabel(h.readiness) : "Not installed"}
                    </span>
                  </li>
                ))}
              </ul>
            ) : null}

            <p className="dialog-help">
              Switch to {done.profile.label} to start projects or sign into harnesses needing login from Machine settings.
            </p>
            <div className="dialog-actions">
              <button
                type="button"
                className="quiet-button"
                onClick={() => {
                  onAdded(done.profile, false);
                  onClose();
                }}
              >
                Done
              </button>
              <button
                type="button"
                className="primary-button"
                onClick={() => {
                  onAdded(done.profile, true);
                  onClose();
                }}
              >
                Switch to {done.profile.label}
              </button>
            </div>
          </>
        ) : (
          <>
            <label>
              SSH host or alias
              <input
                name="sshTarget"
                value={sshTarget}
                onChange={(e) => setSshTarget(e.target.value)}
                placeholder="zeewin2 or user@hostname"
                autoComplete="off"
                spellCheck={false}
                autoFocus
                disabled={busy !== null}
              />
            </label>
            <label>
              Display name
              <input
                name="label"
                value={label}
                onChange={(e) => setLabel(e.target.value)}
                placeholder={targetTrimmed || "Windows Workstation"}
                autoComplete="off"
                spellCheck={false}
                disabled={busy !== null}
              />
            </label>
            <fieldset className="project-section">
              <legend>Background service</legend>
              <label className="own-hands">
                <input
                  type="radio"
                  name="runMode"
                  checked={runMode === "user"}
                  onChange={() => setRunMode("user")}
                  disabled={busy !== null}
                />
                User service (default — no admin required, uses your desktop keychain)
              </label>
              <label className="own-hands">
                <input
                  type="radio"
                  name="runMode"
                  checked={runMode === "boot"}
                  onChange={() => setRunMode("boot")}
                  disabled={busy !== null}
                />
                Unattended boot service (opt-in — survives reboot without desktop login)
              </label>
            </fieldset>

            {promptKind !== null ? (
              <label>
                {promptKind === "hostKey"
                  ? "Verify host key fingerprint above — type yes to trust once"
                  : "SSH key passphrase or authentication response"}
                <input
                  type={promptKind === "passphrase" ? "password" : "text"}
                  name="askpassReply"
                  value={askpassReply}
                  onChange={(e) => setAskpassReply(e.target.value)}
                  placeholder={promptKind === "hostKey" ? "yes" : "Enter passphrase"}
                  autoComplete="off"
                  disabled={busy !== null}
                />
              </label>
            ) : null}

            {probe ? (
              <div className="machine-probe-box" role="status">
                <strong>Detected:</strong> {osBadge(probe.os) || probe.os} ({probe.arch}) · home <code>{probe.remoteHome}</code>
                {probe.currentRelease ? (
                  <>
                    {" "}· installed <code>{probe.currentRelease}</code>
                  </>
                ) : null}
              </div>
            ) : null}

            {busy === "install" || stages.installed || stages.running || stages.boardReady ? (
              <div className="machine-stage-list" role="status">
                <div className="machine-stage" data-done={stages.installed ? "true" : undefined}>
                  <strong>1. Installed</strong>
                  <span>{stages.installed ?? "Uploading & verifying signed release…"}</span>
                </div>
                <div className="machine-stage" data-done={stages.running ? "true" : undefined}>
                  <strong>2. Running</strong>
                  <span>{stages.running ?? "Waiting…"}</span>
                </div>
                <div className="machine-stage" data-done={stages.boardReady ? "true" : undefined}>
                  <strong>3. Board ready</strong>
                  <span>{stages.boardReady ?? "Waiting…"}</span>
                </div>
                <div className="machine-stage" data-done={stages.harnesses ? "true" : undefined}>
                  <strong>4. Harnesses</strong>
                  <span>{stages.harnesses ? `${stages.harnesses.filter((h) => h.installed).length} found` : "Waiting…"}</span>
                </div>
              </div>
            ) : null}

            {error ? (
              <p className="dialog-refusal" role="alert">
                {error}
              </p>
            ) : null}

            <div className="dialog-actions">
              <button type="button" className="quiet-button" onClick={onClose} disabled={busy !== null}>
                Cancel
              </button>
              <button
                type="button"
                className="quiet-button"
                disabled={!targetTrimmed || busy !== null}
                onClick={() => void runProbe()}
              >
                {busy === "probe" ? "Probing…" : "Test connection"}
              </button>
              {probe?.currentRelease ? (
                <button
                  type="button"
                  className="quiet-button"
                  disabled={!targetTrimmed || busy !== null}
                  onClick={() => void runRegisterExisting()}
                >
                  {busy === "register" ? "Saving…" : "Use existing install"}
                </button>
              ) : null}
              <button
                type="button"
                className="primary-button"
                disabled={!targetTrimmed || busy !== null}
                onClick={() => void runInstall()}
              >
                {busy === "install" ? "Installing…" : "Install & connect"}
              </button>
            </div>
          </>
        )}
      </div>
    </Dialog>
  );
}
