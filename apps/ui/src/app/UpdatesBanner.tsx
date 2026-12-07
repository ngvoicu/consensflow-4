// The lines under the command bar about the window's own updates (`UPD-19`): an update on
// offer, downloading, ready or installed, and the one-time macOS Local Network notice. They
// stack with the host's own line in `.shell-banners`, at the density of `.host-down`.

import { type ReactNode, useState } from "react";
import {
  errorText,
  formatBytes,
  type InstallKind,
  isVersionDismissed,
  type LocalNetworkNotice,
  type UpdateSnapshot,
  type UpdatesApi,
  updatesManagedElsewhere,
} from "../host/updates";

/** "macOS" or "Windows", by how the window was installed. */
export function osFamily(kind: InstallKind): string {
  return kind.kind.startsWith("mac") ? "macOS" : kind.kind.startsWith("win") ? "Windows" : "this system";
}

/**
 * Whether the update line shows: an update on offer (unless dismissed for its version),
 * downloading, ready, installing or installed. Never for the Store or a development build.
 */
export function showsUpdateBanner(snapshot: UpdateSnapshot | null, dismissed: string | null): boolean {
  if (!snapshot || updatesManagedElsewhere(snapshot.installKind)) {
    return false;
  }
  const phase = snapshot.phase;
  switch (phase.kind) {
    case "available":
      return phase.version !== dismissed && !isVersionDismissed(phase.version);
    case "downloading":
    case "ready":
    case "installing":
    case "swapped":
      return true;
    default:
      return false;
  }
}

/** Whether any line of `UpdatesBanner` shows. */
export function showsUpdatesBanners(snapshot: UpdateSnapshot | null, dismissed: string | null): boolean {
  return showsUpdateBanner(snapshot, dismissed) || Boolean(snapshot?.localNetworkNotice);
}

export function UpdatesBanner({
  updates,
  snapshot,
  dismissed,
  onDismiss,
  onOpenDialog,
}: {
  updates: UpdatesApi;
  snapshot: UpdateSnapshot;
  /** The version dismissed in this window, when storage could not keep it. */
  dismissed: string | null;
  onDismiss: (version: string) => void;
  onOpenDialog: () => void;
}) {
  return (
    <>
      {showsUpdateBanner(snapshot, dismissed) ? (
        <UpdateLine updates={updates} snapshot={snapshot} onDismiss={onDismiss} onOpenDialog={onOpenDialog} />
      ) : null}
      {snapshot.localNetworkNotice ? <LocalNetworkLine updates={updates} notice={snapshot.localNetworkNotice} /> : null}
    </>
  );
}

function UpdateLine({
  updates,
  snapshot,
  onDismiss,
  onOpenDialog,
}: {
  updates: UpdatesApi;
  snapshot: UpdateSnapshot;
  onDismiss: (version: string) => void;
  onOpenDialog: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const phase = snapshot.phase;

  const run = async (act: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await act();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  const openPage = (version: string) => void run(() => updates.openPage(version));
  const view = (
    <button type="button" className="quiet-button" onClick={onOpenDialog}>
      View update
    </button>
  );

  let tone: "offer" | "progress" | "ready" = "offer";
  let headline: string;
  let detail: string | null = null;
  let actions: ReactNode = null;

  switch (phase.kind) {
    case "available": {
      headline = `ConsensFlow 4 ${phase.version} is available.`;
      if (phase.osTooOld) {
        detail = `Requires ${osFamily(snapshot.installKind)} ${phase.osTooOld.requiredOs}.`;
        actions = (
          <>
            {view}
            <button type="button" className="quiet-button" disabled={busy} onClick={() => openPage(phase.version)}>
              Open download page
            </button>
          </>
        );
      } else if (phase.inApp) {
        actions = (
          <>
            {view}
            <button type="button" className="primary-button" disabled={busy} onClick={() => void run(() => updates.download())}>
              Download update
            </button>
          </>
        );
      } else {
        detail =
          snapshot.installKind.kind === "macAppReadOnlyOrTranslocated"
            ? "Move ConsensFlow 4 to Applications to update it here."
            : phase.manualReason;
        actions = (
          <>
            {view}
            <button type="button" className="primary-button" disabled={busy} onClick={() => openPage(phase.version)}>
              Open download page
            </button>
          </>
        );
      }
      actions = (
        <>
          {actions}
          <button
            type="button"
            className="update-banner-dismiss"
            aria-label="Dismiss update notification"
            onClick={() => onDismiss(phase.version)}
          >
            ×
          </button>
        </>
      );
      break;
    }
    case "downloading": {
      tone = "progress";
      const percent = phase.totalBytes > 0 ? Math.min(100, Math.round((phase.receivedBytes / phase.totalBytes) * 100)) : null;
      headline = `Downloading ${phase.version}…`;
      detail = percent === null ? formatBytes(phase.receivedBytes) : `${percent}%`;
      actions = view;
      break;
    }
    case "ready": {
      tone = "ready";
      headline = `Update ${phase.version} is ready to install.`;
      if (phase.installError) {
        detail = "The last install did not finish; the verified file is kept to try again.";
      }
      actions =
        phase.hostCompatibility.kind === "compatible" ? (
          <>
            {view}
            <button type="button" className="primary-button" disabled={busy} onClick={() => void run(() => updates.install(false))}>
              {busy ? "Installing…" : "Install and restart"}
            </button>
          </>
        ) : (
          // The host must be restarted too: the dialog shows what that would cut first.
          <button type="button" className="primary-button" onClick={onOpenDialog}>
            Pause projects, update &amp; restart
          </button>
        );
      break;
    }
    case "installing":
      tone = "progress";
      headline = phase.message || `Installing ${phase.version}…`;
      break;
    case "swapped":
      tone = "ready";
      headline = `Update ${phase.version} installed — restart ConsensFlow 4.`;
      actions = view;
      break;
    default:
      return null;
  }

  return (
    <div className="update-banner" role="status" data-tone={tone}>
      <span className="update-banner-text">
        <strong>{headline}</strong>
        {detail ? <span className="update-banner-detail">{detail}</span> : null}
        {error ? (
          <span className="update-banner-error" role="alert">
            {error}
          </span>
        ) : null}
      </span>
      {actions ? <span className="update-banner-actions">{actions}</span> : null}
    </div>
  );
}

function LocalNetworkLine({ updates, notice }: { updates: UpdatesApi; notice: LocalNetworkNotice }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const act = async (what: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await what();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="update-banner" role="status" data-tone="notice">
      <span className="update-banner-text">
        <strong>{notice.title}.</strong>
        <span className="update-banner-detail">
          If a machine on your network cannot be reached, allow ConsensFlow 4 in {notice.manualPath}.
        </span>
        {error ? (
          <span className="update-banner-error" role="alert">
            {error}
          </span>
        ) : null}
      </span>
      <span className="update-banner-actions">
        <button type="button" className="quiet-button" disabled={busy} onClick={() => void act(() => updates.openLocalNetworkSettings())}>
          Open System Settings
        </button>
        <button type="button" className="quiet-button" disabled={busy} onClick={() => void act(() => updates.dismissLocalNetworkNotice())}>
          Dismiss
        </button>
      </span>
    </div>
  );
}
