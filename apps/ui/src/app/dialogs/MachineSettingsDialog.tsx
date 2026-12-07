// Machine settings & diagnostics dialog: host identity, local host stop and restart controls,
// remote run mode, staged host updates, per-harness readiness with private "Log in" terminal,
// and safe machine removal (`RM-08`, `RM-12`, `RM-14`, `UPD-18`).

import { useCallback, useEffect, useState } from "react";
import type { HarnessView } from "../../bindings/HarnessView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import type { LinkState } from "../../host/link";
import {
  type LocalHostStatus,
  type MachineProfile,
  type MachineRunMode,
  type MachinesApi,
  osBadge,
} from "../../host/machines";
import { Dialog } from "../parts";
import { harnessName } from "../words";
import { LoginTerminalDialog } from "./LoginTerminalDialog";

function readinessText(h: HarnessView): string {
  if (!h.installed) {
    return "Not installed";
  }
  switch (h.readiness) {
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

export function MachineSettingsDialog({
  bridge,
  machines,
  activeMachineId,
  profile,
  linkState,
  appVersion,
  hasActiveAgents,
  onUpdated,
  onRemoved,
  onClose,
  onPauseReconnect,
  onResumeReconnect,
}: {
  bridge: Bridge;
  machines: MachinesApi;
  activeMachineId: string;
  profile: MachineProfile | null;
  linkState: LinkState;
  appVersion: string;
  hasActiveAgents: boolean;
  onUpdated: (note: string, stagedOnly?: boolean) => void;
  onRemoved: () => void;
  onClose: () => void;
  /** Holds off the window's reconnecting while the local host is restarted on purpose. */
  onPauseReconnect?: () => void;
  /** Ends `onPauseReconnect`; always called once a restart has ended, however it ended. */
  onResumeReconnect?: () => void;
}) {
  const isRemote = activeMachineId !== "local" && profile !== null;
  const label = profile ? profile.label : "Local";
  const connectedHost = linkState.kind === "connected" ? linkState.host : undefined;
  const runningVersion = linkState.kind === "connected" ? linkState.hostVersion : null;
  const isIncompatible =
    linkState.kind === "noHost" && linkState.reason === "terminal" && linkState.terminalCode === "protocolIncompatible";
  const needsUpdate = Boolean(isRemote && runningVersion && appVersion && runningVersion !== appVersion);
  const connectedSince = linkState.kind === "connected" ? linkState.since : 0;

  const [localStatus, setLocalStatus] = useState<LocalHostStatus | null>(null);
  const [harnesses, setHarnesses] = useState<HarnessView[] | null>(null);
  const [loginHarness, setLoginHarness] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [confirmRemove, setConfirmRemove] = useState(false);

  // The local host as the machine switcher shows it: "Update available" when it runs another
  // version than this window, "Incompatible" when it speaks another protocol.
  const localVersion = runningVersion ?? localStatus?.version ?? null;
  const localNeedsRestart =
    !isRemote && (Boolean(localVersion && appVersion && localVersion !== appVersion) || isIncompatible);

  const refreshHarnesses = useCallback(async () => {
    if (linkState.kind !== "connected") {
      return;
    }
    const answer = await ask(bridge, null, { call: "harnesses" });
    if (answer.ok && answer.reply.reply === "harnesses") {
      setHarnesses(answer.reply.harnesses);
    }
  }, [bridge, linkState.kind]);

  useEffect(() => {
    void refreshHarnesses();
  }, [refreshHarnesses]);

  useEffect(() => {
    if (isRemote) {
      return;
    }
    let active = true;
    void machines
      .localHostStatus()
      .then((st) => {
        if (active) {
          setLocalStatus(st);
        }
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [isRemote, machines, connectedSince]);

  const stopLocalHost = async () => {
    setBusy("stopLocal");
    setError(null);
    setNote(null);
    try {
      const stopped = await machines.localHostStop();
      setLocalStatus({ running: false, pid: null, version: null });
      setNote(stopped ? "Local host stopped." : "Local host was already stopped.");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(null);
    }
  };

  const restartLocalHost = async () => {
    if (!machines.localHostRestart) {
      return;
    }
    setBusy("restartLocal");
    setError(null);
    setNote(null);
    onPauseReconnect?.();
    try {
      const out = await machines.localHostRestart(true);
      const paused = out.pausedProjects;
      const said = !out.stopped
        ? `Local host was not running; it starts with this window's version (${appVersion}).`
        : paused.length === 0
          ? `Local host restarting with this window's version (${appVersion}).`
          : `Local host restarting with this window's version (${appVersion}); ${
              paused.length === 1 ? "1 paused project resumes" : `${paused.length} paused projects resume`
            } in their saved conversations: ${paused.join(", ")}.`;
      const msg = out.note ? `${said} ${out.note}` : said;
      setNote(msg);
      onUpdated(msg, false);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      onResumeReconnect?.();
      setBusy(null);
    }
  };

  const triggerUpdate = async (activateNow: boolean) => {
    if (!profile) {
      return;
    }
    setBusy(activateNow ? "activate" : "stage");
    setError(null);
    setNote(null);
    try {
      const out = await machines.updateHost(profile.id, activateNow);
      if (activateNow) {
        const msg = `Updated ${profile.label} to ${out.activatedVersion ?? appVersion}.`;
        setNote(msg);
        onUpdated(msg, false);
      } else {
        const msg = `Staged ${appVersion} on ${profile.label}. Agents keep running until activated.`;
        setNote(msg);
        onUpdated(msg, true);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(null);
    }
  };

  const switchRunMode = async (nextMode: MachineRunMode) => {
    if (!profile || profile.runMode === nextMode) {
      return;
    }
    setBusy("mode");
    setError(null);
    setNote(null);
    try {
      await machines.changeRunMode(profile.id, nextMode);
      const msg = `${profile.label} now uses the ${nextMode === "boot" ? "boot" : "user"} background service.`;
      setNote(msg);
      onUpdated(msg);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(null);
    }
  };

  const removeMachine = async () => {
    if (!profile) {
      return;
    }
    setBusy("remove");
    setError(null);
    try {
      await machines.remove(profile.id);
      onRemoved();
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(null);
    }
  };

  return (
    <Dialog labelledBy="machine-settings-title" onClose={onClose} kind="settings">
      <div className="dialog-form">
        <h2 id="machine-settings-title">Machine settings · {label}</h2>

        <fieldset className="project-section">
          <legend>Host diagnostics</legend>
          <dl className="machine-facts">
            <div>
              <dt>Target</dt>
              <dd>{profile ? profile.sshTarget : "Local IPC socket"}</dd>
            </div>
            <div>
              <dt>System</dt>
              <dd>
                {connectedHost
                  ? `${osBadge(connectedHost.os) || connectedHost.os} (${connectedHost.arch}) · ${connectedHost.hostname}`
                  : profile?.lastOs
                    ? `${osBadge(profile.lastOs)} (${profile.lastArch ?? "?"})`
                    : "Not connected"}
              </dd>
            </div>
            <div>
              <dt>Version</dt>
              <dd>
                Running: <code>{runningVersion ?? "unknown"}</code> · Window: <code>{appVersion}</code>
              </dd>
            </div>
            {connectedHost?.hostId ? (
              <div>
                <dt>Host ID</dt>
                <dd>
                  <code>{connectedHost.hostId}</code>
                </dd>
              </div>
            ) : null}
          </dl>
        </fieldset>

        {!isRemote ? (
          <fieldset className="project-section">
            <legend>Local host</legend>
            <p className="dialog-help">
              {localStatus?.running
                ? `Running (PID ${localStatus.pid ?? "?"}, version ${localStatus.version ?? "?"}). Stopping it ends any local agent terminals.`
                : "Local host is not currently running."}
            </p>
            {localNeedsRestart ? (
              <p className="dialog-help">
                {isIncompatible
                  ? `${localVersion ? `Local host runs ${localVersion} and` : "Local host"} speaks another protocol than this window (${appVersion}): it is Incompatible. Restarting stops it and starts the one this window ships; projects it cannot list are resumed from the project list.`
                  : `Update available: local host runs ${localVersion}; this window ships ${appVersion}. Restarting pauses open projects and resumes them in their saved conversations.`}
              </p>
            ) : null}
            <div className="staff-tools">
              {machines.localHostRestart ? (
                <button
                  type="button"
                  className={localNeedsRestart ? "primary-button" : "quiet-button"}
                  disabled={busy !== null || (localStatus?.running === false && !isIncompatible)}
                  onClick={() => void restartLocalHost()}
                >
                  {busy === "restartLocal" ? "Restarting…" : "Restart local host"}
                </button>
              ) : null}
              <button
                type="button"
                className="danger-button"
                disabled={busy !== null || localStatus?.running === false}
                onClick={() => void stopLocalHost()}
              >
                {busy === "stopLocal" ? "Stopping…" : "Stop local host"}
              </button>
            </div>
          </fieldset>
        ) : (
          <>
            <fieldset className="project-section">
              <legend>Background service</legend>
              <div className="staff-tools">
                <button
                  type="button"
                  className={profile.runMode === "user" ? "primary-button" : "quiet-button"}
                  disabled={busy !== null}
                  onClick={() => void switchRunMode("user")}
                >
                  User service
                </button>
                <button
                  type="button"
                  className={profile.runMode === "boot" ? "primary-button" : "quiet-button"}
                  disabled={busy !== null}
                  onClick={() => void switchRunMode("boot")}
                >
                  Unattended boot service
                </button>
              </div>
            </fieldset>

            {needsUpdate || isIncompatible ? (
              <fieldset className="project-section">
                <legend>Host update</legend>
                <p className="dialog-help">
                  {isIncompatible
                    ? `Protocol versions do not overlap (running ${runningVersion ?? "older"}, window wants ${appVersion}). Remote agents are left untouched until you update.`
                    : `Host runs ${runningVersion}; this window ships ${appVersion}. You can stage the update while agents continue working or activate it now.`}
                </p>
                <div className="staff-tools">
                  {!isIncompatible ? (
                    <button
                      type="button"
                      className="quiet-button"
                      disabled={busy !== null}
                      onClick={() => void triggerUpdate(false)}
                    >
                      {busy === "stage" ? "Staging…" : "Stage update in background"}
                    </button>
                  ) : null}
                  <button
                    type="button"
                    className="primary-button"
                    disabled={busy !== null}
                    onClick={() => void triggerUpdate(true)}
                  >
                    {busy === "activate"
                      ? "Updating…"
                      : isIncompatible
                        ? "Stage & update host (stops running agents)"
                        : "Stop agents & update host"}
                  </button>
                </div>
              </fieldset>
            ) : null}
          </>
        )}

        {harnesses ? (
          <fieldset className="project-section">
            <legend>Harnesses on {label}</legend>
            <ul className="machine-harness-list" aria-label="Harness readiness">
              {harnesses.map((h) => (
                <li key={h.id} className="machine-harness-row">
                  <div>
                    <span className="machine-harness-name">{harnessName(h.id)}</span>
                    {h.detail ? <span className="machine-harness-detail"> · {h.detail}</span> : null}
                  </div>
                  <div className="staff-tools">
                    <span className="machine-harness-state" data-tone={h.installed && h.readiness === "ready" ? "ok" : "warn"}>
                      {readinessText(h)}
                    </span>
                    {h.installed ? (
                      <button
                        type="button"
                        className="quiet-button"
                        onClick={() => setLoginHarness(h.id)}
                      >
                        Log in
                      </button>
                    ) : null}
                  </div>
                </li>
              ))}
            </ul>
          </fieldset>
        ) : null}

        {isRemote ? (
          <fieldset className="project-section">
            <legend>Remove machine</legend>
            <p className="dialog-help">
              Removing {profile.label} only removes it from this computer&apos;s machine list. Remote project files and board records are never deleted.
            </p>
            {confirmRemove ? (
              <div className="staff-tools">
                <button
                  type="button"
                  className="danger-button"
                  disabled={busy !== null}
                  onClick={() => void removeMachine()}
                >
                  {busy === "remove"
                    ? "Removing…"
                    : hasActiveAgents
                      ? "Agents are running — remove anyway"
                      : "Yes, remove machine"}
                </button>
                <button type="button" className="quiet-button" onClick={() => setConfirmRemove(false)}>
                  Keep it
                </button>
              </div>
            ) : (
              <div>
                <button type="button" className="danger-button" onClick={() => setConfirmRemove(true)}>
                  Remove machine…
                </button>
              </div>
            )}
          </fieldset>
        ) : null}

        {note ? (
          <p className="dialog-note" role="status">
            {note}
          </p>
        ) : null}
        {error ? (
          <p className="dialog-refusal" role="alert">
            {error}
          </p>
        ) : null}

        <div className="dialog-actions">
          <button type="button" className="primary-button" onClick={onClose}>
            Close
          </button>
        </div>
      </div>

      {loginHarness ? (
        <LoginTerminalDialog
          bridge={bridge}
          harnessId={loginHarness}
          hostLabel={label}
          isRemote={isRemote}
          onDone={() => void refreshHarnesses()}
          onClose={() => setLoginHarness(null)}
        />
      ) : null}
    </Dialog>
  );
}
