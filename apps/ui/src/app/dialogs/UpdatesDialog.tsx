// The Updates dialog (`UPD-19`): the window's version and how it was installed, the channel,
// where an update stands, and what installing it would do to the local host and its agents.
// Opened from the command bar, the machine menu, a banner, or the native "Check for Updates…".

import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import type { Link } from "../../host/link";
import {
  channelName,
  errorText,
  formatBytes,
  formatPubDate,
  type HostCompatibilityView,
  type InstallKind,
  type LocalHostReadinessView,
  type UpdateChannel,
  type UpdatePhase,
  type UpdateSnapshot,
  type UpdatesApi,
  updatesManagedElsewhere,
} from "../../host/updates";
import { Dialog } from "../parts";
import { osFamily } from "../UpdatesBanner";

type Busy = "check" | "channel" | "keep" | "download" | "install" | "pauseInstall" | "page" | "settings" | "notice";

/** The version a release page address names (`…/tag/v4.0.1` → `4.0.1`); the shell checks it. */
export function versionFromPageUrl(pageUrl: string | null): string | undefined {
  const last = pageUrl?.split(/[?#]/, 1)[0]?.split("/").filter(Boolean).pop();
  if (!last) {
    return undefined;
  }
  return last.replace(/^v/, "");
}

function installKindWords(kind: InstallKind): { badge: string; help: string | null } {
  switch (kind.kind) {
    case "macAppWritable":
      return { badge: "macOS app", help: null };
    case "winNsisInstalled":
      return { badge: "Windows installer", help: null };
    case "macAppReadOnlyOrTranslocated":
      return {
        badge: "Move to Applications",
        help: `This copy cannot replace itself (${kind.reason}). Move ConsensFlow 4 to the Applications folder and open it from there to update in place, or install the update from its download page.`,
      };
    case "winPortableExe":
    case "winPortableZip":
      return {
        badge: "Portable",
        help: "A portable copy does not install updates itself: download the new release from its page and replace this copy with it.",
      };
    case "winMsixStore":
      return { badge: "Managed by Microsoft Store", help: "The Microsoft Store keeps this copy up to date." };
    case "devOrCandidate":
      return { badge: "Disabled in development/candidate build", help: kind.reason };
  }
}

function hostCompatibilityWords(compat: HostCompatibilityView): string {
  switch (compat.kind) {
    case "compatible":
      return "The local host and its agent terminals keep running across the update.";
    case "requiresHostRestart":
      return `The local host speaks protocol ${compat.runningMin}–${compat.runningMax}; this update needs ${compat.updateMin}–${compat.updateMax}, so the host restarts with it.`;
    case "unknown":
      return "Whether the local host can keep running across the update is not known until it is asked.";
  }
}

function lastChecked(ms: number | null): string | null {
  if (ms === null) {
    return null;
  }
  const when = new Date(ms);
  return Number.isNaN(when.getTime()) ? null : when.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

export function UpdatesDialog({
  updates,
  snapshot,
  link,
  onSnapshot,
  onClose,
}: {
  updates: UpdatesApi;
  snapshot: UpdateSnapshot | null;
  link?: Pick<Link, "pauseReconnect" | "resumeReconnect"> | undefined;
  /** A snapshot a command answered with (events carry the same, perhaps later). */
  onSnapshot: (snapshot: UpdateSnapshot) => void;
  onClose: () => void;
}) {
  const [busy, setBusy] = useState<Busy | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [readiness, setReadiness] = useState<LocalHostReadinessView | null>(null);
  const [readinessError, setReadinessError] = useState<string | null>(null);
  const [readinessLoading, setReadinessLoading] = useState(false);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const run = async (what: Busy, act: () => Promise<UpdateSnapshot | void>): Promise<boolean> => {
    setBusy(what);
    setError(null);
    try {
      const answer = await act();
      if (answer && alive.current) {
        onSnapshot(answer);
      }
      return true;
    } catch (err) {
      if (alive.current) {
        setError(errorText(err));
      }
      return false;
    } finally {
      if (alive.current) {
        setBusy(null);
      }
    }
  };

  const phaseKind = snapshot?.phase.kind;
  const wantsReadiness =
    snapshot !== null && snapshot.inAppSupported && (phaseKind === "available" || phaseKind === "ready");
  const refreshReadiness = useCallback(async () => {
    setReadinessLoading(true);
    setReadinessError(null);
    try {
      const view = await updates.readiness();
      if (alive.current) {
        setReadiness(view);
      }
    } catch (err) {
      if (alive.current) {
        setReadinessError(errorText(err));
      }
    } finally {
      if (alive.current) {
        setReadinessLoading(false);
      }
    }
  }, [updates]);
  useEffect(() => {
    if (wantsReadiness) {
      void refreshReadiness();
    }
  }, [wantsReadiness, phaseKind, refreshReadiness]);

  if (!snapshot) {
    return (
      <Dialog labelledBy="updates-dialog-title" onClose={onClose} kind="settings">
        <div className="dialog-form updates-dialog">
          <h2 id="updates-dialog-title">Updates</h2>
          <p className="dialog-help" aria-live="polite">
            Reading the update status…
          </p>
          <div className="dialog-actions">
            <button type="button" className="primary-button" onClick={onClose}>
              Close
            </button>
          </div>
        </div>
      </Dialog>
    );
  }

  const phase = snapshot.phase;
  const kind = snapshot.installKind;
  const words = installKindWords(kind);
  const managedElsewhere = updatesManagedElsewhere(kind);
  const manualOnly = kind.kind === "macAppReadOnlyOrTranslocated" || kind.kind === "winPortableExe" || kind.kind === "winPortableZip";
  const moving = phase.kind === "checking" || phase.kind === "downloading" || phase.kind === "installing" || phase.kind === "swapped" || snapshot.swapped;
  const canCheck = !managedElsewhere && !moving;
  const offeredVersion =
    phase.kind === "available" || phase.kind === "downloading" || phase.kind === "ready" ? phase.version : undefined;

  const check = () => void run("check", () => updates.check(true));
  const openPage = (version?: string) => void run("page", () => updates.openPage(version));
  const chooseChannel = async (channel: UpdateChannel) => {
    if (channel === snapshot.channel && snapshot.preferenceProblem === null) {
      return;
    }
    if (await run("channel", () => updates.setChannel(channel))) {
      await run("check", () => updates.check(true));
    }
  };
  const pauseAndInstall = async () => {
    setBusy("pauseInstall");
    setError(null);
    link?.pauseReconnect?.();
    try {
      const answer = await updates.pauseAndInstall();
      if (!answer.swapped) {
        // Nothing was swapped in: the window stays, and finds its host again.
        link?.resumeReconnect?.();
      }
      if (alive.current) {
        onSnapshot(answer);
      }
    } catch (err) {
      link?.resumeReconnect?.();
      if (alive.current) {
        setError(errorText(err));
      }
    } finally {
      if (alive.current) {
        setBusy(null);
      }
    }
  };

  return (
    <Dialog labelledBy="updates-dialog-title" onClose={onClose} kind="settings">
      <div className="dialog-form updates-dialog">
        <div className="updates-head">
          <h2 id="updates-dialog-title">Updates</h2>
          <span className="updates-version">v{snapshot.currentVersion}</span>
          <span className="updates-kind" data-kind={kind.kind}>
            {words.badge}
          </span>
        </div>

        {words.help ? (
          <div className="updates-install-note">
            <p className="dialog-help">{words.help}</p>
            {manualOnly ? (
              <div className="staff-tools">
                <button
                  type="button"
                  className="quiet-button"
                  disabled={busy !== null}
                  onClick={() => openPage(offeredVersion ?? snapshot.currentVersion)}
                >
                  Open download page
                </button>
              </div>
            ) : null}
          </div>
        ) : null}

        {snapshot.preferenceProblem !== null ? (
          <div className="updates-warning" role="alert">
            <p>
              <strong>Update settings could not be read.</strong> {snapshot.preferenceProblem}
            </p>
            <div className="staff-tools">
              <button type="button" className="quiet-button" disabled={busy !== null} onClick={() => void run("keep", () => updates.keepChannel())}>
                {busy === "keep" ? "Saving…" : `Keep ${channelName(snapshot.channel)}`}
              </button>
            </div>
          </div>
        ) : null}

        {!managedElsewhere ? (
          <div className="updates-channel">
            <span className="updates-label" id="updates-channel-label">
              Channel
            </span>
            <div className="updates-segmented" role="group" aria-labelledby="updates-channel-label">
              {(["alpha", "stable"] as const).map((one) => (
                <button
                  key={one}
                  type="button"
                  aria-pressed={snapshot.channel === one}
                  data-active={snapshot.channel === one ? "true" : undefined}
                  disabled={moving || busy !== null}
                  onClick={() => void chooseChannel(one)}
                >
                  {channelName(one)}
                </button>
              ))}
            </div>
            <span className="dialog-help">
              {snapshot.channel === "alpha" ? "Every alpha release, as soon as it is out." : "Only releases marked stable."}
            </span>
          </div>
        ) : null}

        {!managedElsewhere ? (
          <section className="project-section updates-status" aria-live="polite" aria-label="Update status">
            <PhaseView
              snapshot={snapshot}
              phase={phase}
              busy={busy}
              readiness={readiness}
              readinessError={readinessError}
              readinessLoading={readinessLoading}
              onRefreshReadiness={() => void refreshReadiness()}
              onCheck={check}
              onOpenPage={openPage}
              onDownload={() => void run("download", () => updates.download())}
              onInstall={() => void run("install", () => updates.install(false))}
              onPauseAndInstall={() => void pauseAndInstall()}
            />
          </section>
        ) : (
          <p className="dialog-help" aria-live="polite">
            {kind.kind === "winMsixStore"
              ? "Updates come through the Microsoft Store; this window does not check for them."
              : "This build does not check for updates."}
          </p>
        )}

        {snapshot.localNetworkNotice ? (
          <section className="project-section updates-notice" aria-label={snapshot.localNetworkNotice.title}>
            <strong>{snapshot.localNetworkNotice.title}</strong>
            <p className="dialog-help">{snapshot.localNetworkNotice.body}</p>
            <p className="dialog-help">
              In System Settings: <span className="updates-path">{snapshot.localNetworkNotice.manualPath}</span>
            </p>
            <div className="staff-tools">
              <button
                type="button"
                className="quiet-button"
                disabled={busy !== null}
                onClick={() => void run("settings", () => updates.openLocalNetworkSettings())}
              >
                Open System Settings
              </button>
              <button
                type="button"
                className="quiet-button"
                disabled={busy !== null}
                onClick={() => void run("notice", () => updates.dismissLocalNetworkNotice())}
              >
                Dismiss
              </button>
            </div>
          </section>
        ) : null}

        {error ? (
          <p className="dialog-refusal" role="alert">
            {error}
          </p>
        ) : null}

        <div className="dialog-actions">
          {canCheck ? (
            <button type="button" className="quiet-button" disabled={busy !== null} onClick={check}>
              {busy === "check" ? "Checking…" : "Check for updates"}
            </button>
          ) : null}
          <button type="button" className="primary-button" onClick={onClose}>
            Close
          </button>
        </div>
      </div>
    </Dialog>
  );
}

function ReleaseFacts({ version, pubDate, size }: { version: string; pubDate: string; size: number | null }) {
  return (
    <dl className="machine-facts updates-facts">
      <div>
        <dt>Version</dt>
        <dd>
          <code>{version}</code>
        </dd>
      </div>
      {pubDate ? (
        <div>
          <dt>Released</dt>
          <dd>{formatPubDate(pubDate)}</dd>
        </div>
      ) : null}
      {size !== null ? (
        <div>
          <dt>Size</dt>
          <dd>{formatBytes(size)}</dd>
        </div>
      ) : null}
    </dl>
  );
}

function ReleaseNotes({ notes }: { notes: string }) {
  if (!notes.trim()) {
    return null;
  }
  // Plain text, never markup: the feed's words are shown as written.
  return (
    <pre className="updates-notes" tabIndex={0} aria-label="Release notes">
      {notes}
    </pre>
  );
}

function PhaseView({
  snapshot,
  phase,
  busy,
  readiness,
  readinessError,
  readinessLoading,
  onRefreshReadiness,
  onCheck,
  onOpenPage,
  onDownload,
  onInstall,
  onPauseAndInstall,
}: {
  snapshot: UpdateSnapshot;
  phase: UpdatePhase;
  busy: Busy | null;
  readiness: LocalHostReadinessView | null;
  readinessError: string | null;
  readinessLoading: boolean;
  onRefreshReadiness: () => void;
  onCheck: () => void;
  onOpenPage: (version?: string) => void;
  onDownload: () => void;
  onInstall: () => void;
  onPauseAndInstall: () => void;
}): ReactNode {
  const idle = busy === null;
  switch (phase.kind) {
    case "idle": {
      const checked = lastChecked(snapshot.lastCheckedMs);
      return (
        <div className="updates-phase" data-phase="idle">
          <p className="updates-headline">You&apos;re up to date</p>
          <p className="dialog-help">
            {phase.upToDateVersion ? `${phase.upToDateVersion} is the latest ${channelName(snapshot.channel)} release.` : null}
            {phase.upToDateVersion && checked ? " " : null}
            {checked ? `Last checked ${checked}.` : phase.upToDateVersion ? null : "Not checked yet in this window."}
          </p>
        </div>
      );
    }
    case "noReleaseYet": {
      const checked = lastChecked(snapshot.lastCheckedMs);
      return (
        <div className="updates-phase" data-phase="no-release-yet">
          <p className="updates-headline">No stable release published yet</p>
          <p className="dialog-help">
            Switch to the Alpha channel for prereleases, or check again later.
            {checked ? ` Last checked ${checked}.` : null}
          </p>
        </div>
      );
    }
    case "checking":
      return (
        <div className="updates-phase" data-phase="checking">
          <p className="updates-headline">Checking for updates…</p>
        </div>
      );
    case "available": {
      const page = (
        <button type="button" className={phase.inApp && !phase.osTooOld ? "link-button" : "primary-button"} disabled={!idle} onClick={() => onOpenPage(phase.version)}>
          Open download page
        </button>
      );
      return (
        <div className="updates-phase" data-phase="available">
          <p className="updates-headline">ConsensFlow 4 {phase.version} is available</p>
          <ReleaseFacts version={phase.version} pubDate={phase.pubDate} size={phase.targetSize} />
          {phase.osTooOld ? (
            <p className="updates-caution">
              Requires {osFamily(snapshot.installKind)} {phase.osTooOld.requiredOs} (running {phase.osTooOld.currentOs}).
            </p>
          ) : !phase.inApp ? (
            <p className="dialog-help">
              {snapshot.installKind.kind === "macAppReadOnlyOrTranslocated"
                ? "Move to Applications to install updates here; until then, install this one from its download page."
                : phase.manualReason ?? "This update is installed from its download page."}
            </p>
          ) : (
            <p className="dialog-help">{hostCompatibilityWords(phase.hostCompatibility)}</p>
          )}
          <ReleaseNotes notes={phase.notes} />
          <div className="staff-tools">
            {phase.inApp && !phase.osTooOld ? (
              <>
                <button type="button" className="primary-button" disabled={!idle} onClick={onDownload}>
                  {busy === "download" ? "Starting download…" : "Download update"}
                </button>
                {page}
              </>
            ) : (
              page
            )}
          </div>
        </div>
      );
    }
    case "downloading": {
      const total = phase.totalBytes;
      const percent = total > 0 ? Math.min(100, Math.round((phase.receivedBytes / total) * 100)) : null;
      return (
        <div className="updates-phase" data-phase="downloading">
          <p className="updates-headline">Downloading {phase.version}…</p>
          <progress className="updates-progress" value={phase.receivedBytes} max={total || 1} aria-label={`Downloading ${phase.version}`} />
          <p className="updates-bytes">
            {formatBytes(phase.receivedBytes)}
            {total > 0 ? ` / ${formatBytes(total)}` : ""}
            {percent !== null ? ` (${percent}%)` : ""}
          </p>
        </div>
      );
    }
    case "ready": {
      const compat = phase.hostCompatibility.kind;
      const needsHostRestart = compat === "requiresHostRestart" || (compat === "unknown" && readiness?.running === true);
      const blockers = readiness?.readiness.blockers ?? [];
      const openProjects = readiness?.readiness.openProjects ?? [];
      return (
        <div className="updates-phase" data-phase="ready">
          <p className="updates-headline">Update {phase.version} is ready to install</p>
          <ReleaseFacts version={phase.version} pubDate={phase.pubDate} size={phase.fileSize} />
          <p className="updates-verified">
            Downloaded and verified (SHA-256 <code title={phase.sha256}>{phase.sha256.slice(0, 12)}…</code>).
          </p>
          {phase.installError ? (
            <p className="dialog-refusal" role="alert">
              The install did not finish ({phase.installError.replace(/[.\s]+$/, "")}). The verified file is still ready: you can try again.
            </p>
          ) : null}
          <ReleaseNotes notes={phase.notes} />

          <div className="updates-host">
            <div className="updates-host-head">
              <span className="updates-label">Local host</span>
              <button type="button" className="link-button" disabled={readinessLoading} onClick={onRefreshReadiness}>
                {readinessLoading ? "Refreshing…" : "Refresh"}
              </button>
            </div>
            {readinessError ? <p className="dialog-refusal">{readinessError}</p> : null}
            {readiness && !readiness.running ? (
              <p className="dialog-help">No local host is running; the new one starts with the updated window.</p>
            ) : null}
            {readiness?.readiness.error ? <p className="dialog-help">The host could not say what is running: {readiness.readiness.error}</p> : null}
            {needsHostRestart ? (
              <>
                <p className="dialog-help">
                  {compat === "requiresHostRestart" ? hostCompatibilityWords(phase.hostCompatibility) : "The local host restarts with this update."}{" "}
                  Open projects are paused, keeping their saved conversations, and resumed after the relaunch.
                  {openProjects.length > 0 ? ` Open now: ${openProjects.join(", ")}.` : ""}
                </p>
                <BlockerList blockers={blockers} />
              </>
            ) : (
              <>
                <p className="dialog-help">
                  {compat === "compatible"
                    ? "The local cf-host and its live agent terminals stay running across the restart."
                    : hostCompatibilityWords(phase.hostCompatibility)}
                </p>
                {blockers.length > 0 ? <BlockerList blockers={blockers} /> : null}
              </>
            )}
          </div>

          <div className="staff-tools">
            {needsHostRestart ? (
              <button type="button" className="primary-button" disabled={!idle} onClick={onPauseAndInstall}>
                {busy === "pauseInstall" ? "Pausing projects…" : "Pause projects, update & restart"}
              </button>
            ) : (
              <>
                <button type="button" className="primary-button" disabled={!idle} onClick={onInstall}>
                  {busy === "install" ? "Installing…" : "Install and restart"}
                </button>
                <button
                  type="button"
                  className="quiet-button"
                  disabled={!idle}
                  title="Also restart the local host now, pausing and then resuming its projects"
                  onClick={onPauseAndInstall}
                >
                  {busy === "pauseInstall" ? "Pausing projects…" : "Pause projects, update & restart"}
                </button>
              </>
            )}
          </div>
        </div>
      );
    }
    case "installing":
      return (
        <div className="updates-phase" data-phase="installing">
          <p className="updates-headline">{phase.message || "Installing update…"}</p>
        </div>
      );
    case "swapped":
      return (
        <div className="updates-phase" data-phase="swapped">
          <p className="updates-headline">Update {phase.version} installed</p>
          <p className="dialog-help">{phase.message || "Update installed; please quit and reopen ConsensFlow 4."}</p>
        </div>
      );
    case "error":
      return (
        <div className="updates-phase" data-phase="error">
          <p className="dialog-refusal" role="alert">
            {phase.message}
          </p>
          <div className="staff-tools">
            <button type="button" className="quiet-button" disabled={!idle} onClick={onCheck}>
              {busy === "check" ? "Checking…" : "Check again"}
            </button>
            {phase.pageUrl ? (
              <button type="button" className="quiet-button" disabled={!idle} onClick={() => onOpenPage(versionFromPageUrl(phase.pageUrl))}>
                Open download page
              </button>
            ) : null}
          </div>
        </div>
      );
  }
}

function BlockerList({ blockers }: { blockers: LocalHostReadinessView["readiness"]["blockers"] }) {
  if (blockers.length === 0) {
    return null;
  }
  return (
    <>
      <p className="updates-caution">
        {blockers.length === 1 ? "1 agent terminal is at work and" : `${blockers.length} agent terminals are at work and`} would be
        cut by a restart now:
      </p>
      <ul className="updates-blockers" aria-label="Agent terminals at work">
        {blockers.map((one) => (
          <li key={`${one.projectSlug}/${one.member}/${one.task ?? ""}`}>
            <span className="updates-blocker-project">{one.projectName}</span>
            <span className="updates-blocker-member">@{one.member}</span>
            {one.task ? <span className="updates-blocker-task">{one.task}</span> : null}
            <span className="updates-blocker-reason">{one.reason}</span>
          </li>
        ))}
      </ul>
    </>
  );
}
