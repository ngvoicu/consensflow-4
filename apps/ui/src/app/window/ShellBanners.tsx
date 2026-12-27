import type { BoardView } from "../../bindings/BoardView";
import type { ProjectView } from "../../bindings/ProjectView";
import type { UpdatesApi } from "../../host/updates";
import { ComputerUseWarnings } from "../desktop";
import { InboxBanner, inboxItemsOf } from "../InboxBanner";
import { NoticesBanner } from "../NoticesBanner";
import { UpdatesBanner } from "../UpdatesBanner";
import type { BrowserSignIn } from "./useBrowserSignIn";
import type { DesktopControl } from "./useDesktopControl";
import type { Host } from "./useHost";
import type { WindowDialog } from "./useOverlays";
import type { StartupNotices } from "./useStartupNotices";
import type { Updates } from "./useUpdates";

/** What is out of the ordinary, said under the command bar: nothing at all while there is nothing to say. */
export function ShellBanners({
  host,
  computerUse,
  browser,
  updater,
  updates,
  notices,
  projects,
  project,
  board,
  onRetry,
  onInboxOf,
  onOpen,
}: {
  host: Host;
  computerUse: DesktopControl["computerUse"];
  browser: BrowserSignIn;
  updater: UpdatesApi | undefined;
  updates: Updates;
  notices: StartupNotices;
  projects: readonly ProjectView[] | null;
  project: string | null;
  board: BoardView | null;
  onRetry: () => void;
  onInboxOf: (slug: string) => void;
  onOpen: (dialog: WindowDialog) => void;
}) {
  const inboxItems = inboxItemsOf(projects, board, host.connected, host.can.routines);
  const hasBanners =
    computerUse.warnings.length > 0 || browser.warning !== null || !inTouch(host) || updates.banner !== null ||
    notices.warnings.length > 0 || notices.banners.length > 0 || inboxItems.length > 0;
  if (!hasBanners) {
    return null;
  }
  return (
    <div className="shell-banners">
      {/* First in the stack: a warning of Computer Use is not pushed down by what else is said here. */}
      <ComputerUseWarnings warnings={computerUse.warnings} />
      {browser.warning !== null ? (
        <p className="browser-auth-banner" role="alert">
          <span>{browser.warning}</span>
          <button type="button" className="quiet-button" onClick={browser.clearWarning}>
            Dismiss
          </button>
        </p>
      ) : null}
      <ConnectionBanner host={host} onRetry={onRetry} onMachineSettings={() => onOpen({ kind: "machineSettings" })} />
      {updater && updates.banner ? (
        <UpdatesBanner updates={updater} snapshot={updates.banner} onDismiss={updates.dismissBanner} onOpenDialog={() => onOpen({ kind: "updates" })} />
      ) : null}
      {notices.warnings.map((warning) => (
        <p key={warning.id} className="notice-warning" role="alert">
          <span className="banner-text">{warning.text}</span>
          <span className="banner-actions">
            <button
              type="button"
              className="quiet-button"
              aria-label="Dismiss startup notice warning"
              onClick={() => notices.clearFailure(warning.id)}
            >
              Dismiss
            </button>
          </span>
        </p>
      ))}
      <NoticesBanner items={notices.banners} onAction={notices.run} />
      <InboxBanner items={inboxItems} current={project} canThreads={host.can.threads} onOpen={onInboxOf} />
    </div>
  );
}

/** Whether the host is connected, with no heartbeat missed: `ConnectionBanner` has nothing to say. */
function inTouch({ state }: Host): boolean {
  return state.kind === "connected" && (!state.health || state.health.status === "connected");
}

/** How the connection to the host stands, where it is not simply there. */
function ConnectionBanner({ host, onRetry, onMachineSettings }: { host: Host; onRetry: () => void; onMachineSettings: () => void }) {
  const { state, label } = host;
  if (state.kind === "noHost") {
    return (
      <p className="host-down" role="alert">
        <strong>
          {state.reason === "terminal"
            ? state.terminalCode === "protocolIncompatible"
              ? `Incompatible host on ${label}.`
              : `Connection to ${label} needs attention.`
            : "The host is not running."}
        </strong>{" "}
        {state.why}{" "}
        {state.reason === "terminal" ? (
          <>
            {host.hasShell ? (
              <button type="button" className="quiet-button" onClick={onMachineSettings}>
                Machine settings
              </button>
            ) : null}{" "}
            <button type="button" className="quiet-button" onClick={onRetry}>
              Retry
            </button>
          </>
        ) : (
          "Reconnecting automatically…"
        )}
      </p>
    );
  }
  if (state.kind === "connecting") {
    return (
      <p className="host-down" role="status" data-tone="waiting">
        <strong>Connecting to {host.isRemote ? label : "the host"}…</strong>
      </p>
    );
  }
  if (!state.health || state.health.status === "connected") {
    return null;
  }
  const unreachable = state.health.status === "unreachable";
  return (
    <p className="host-down" role="status" data-tone="waiting">
      <strong>{unreachable ? `${label} is unreachable.` : `Connection to ${label} is degraded.`}</strong>{" "}
      {unreachable ? "Waiting to reconnect; remote agents continue running." : `Missed ${state.health.missedPongs} heartbeat(s).`}
    </p>
  );
}
