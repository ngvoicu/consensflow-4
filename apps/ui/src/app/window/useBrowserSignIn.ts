import { useCallback, useEffect, useRef, useState } from "react";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { BrowserLoginRequestView } from "../../bindings/BrowserLoginRequestView";
import type { HostRequest } from "../../bindings/HostRequest";
import type { Link } from "../../host/link";
import { errorText } from "../../host/updates";
import type { LoginRequests } from "../Board";
import { newerBrowserAuth } from "../browser";
import { useLatest } from "../hooks";
import { type Host, useHostReach } from "./useHost";

/** The browser as the host told of it, and the reach it was told on. */
interface Told {
  session: BrowserAuthSessionView;
  reach: number;
}

export type BrowserSignIn = ReturnType<typeof useBrowserSignIn>;

/**
 * The host's CF4 browser, for who waits for a sign-in in it: every project on the host shares it.
 * Known only on the reach it was told on. A host that is gone, not answering or being left
 * has nothing waiting that could be opened or dismissed.
 */
export function useBrowserSignIn({ link, host, onSaid }: { link: Link; host: Host; onSaid: (words: string) => void }) {
  const { machineId, label } = host;
  const reach = useHostReach(host, host.can.browserUse && !host.leaving);
  const reachNow = useLatest(reach);
  const [told, setTold] = useState<Told | null>(null);
  const session = told?.reach === reach ? told.session : null;
  const latest = useRef<Told | null>(null);
  if (latest.current?.reach !== reach) {
    latest.current = null;
  }
  const asks = useRef(0);
  const [viewerOpen, setViewerOpen] = useState(false);
  /** Persistent host-level browser cleanup warning (e.g. Dismiss removed the strip while browser teardown stayed pending). */
  const [warning, setWarning] = useState<string | null>(null);
  /** Active login requests for which the headless remote viewer was already auto-opened in this window. */
  const autoViewed = useRef(new Set<string>());
  const viewKey = (request: BrowserLoginRequestView) => `${machineId}:${request.id}:${request.createdAtMs}`;
  /**
   * Takes what the host told of its browser on the reach it was asked for, or listened for, on:
   * never what lands on a later reach or while the host is not reached, and never a snapshot
   * older than the one held. Returns `true` iff accepted as current.
   */
  const tell = useCallback(
    (on: number, next: BrowserAuthSessionView): boolean => {
      if (on !== reachNow.current) {
        return false;
      }
      const current = latest.current?.reach === on ? latest.current.session : null;
      if (current !== null && next.updatedAtMs < current.updatedAtMs) {
        return false;
      }
      latest.current = { session: next, reach: on };
      setTold((was) => ({ session: newerBrowserAuth(was?.reach === on ? was.session : null, next), reach: on }));
      return true;
    },
    [reachNow],
  );
  /** Reads the browser again. An answer that something was asked of it since is not taken. */
  const refresh = (on: number) => {
    const asked = asks.current;
    void link
      .request({ op: "browserAuthStatus" })
      .then((answer) => {
        if (answer.kind === "browserAuth" && asks.current === asked) {
          tell(on, answer.session);
        }
      })
      .catch(() => undefined);
  };
  // Told by the host as it changes, and read on each reach of it: what changed while it was gone was not told.
  useEffect(() => {
    if (reach === null) {
      return;
    }
    const off = link.onEvent((event) => {
      if (event.event === "browserAuthChanged") {
        tell(reach, event.session);
      }
    });
    void link
      .request({ op: "browserAuthStatus" })
      .then((answer) => {
        if (answer.kind === "browserAuth") {
          tell(reach, answer.session);
        }
      })
      .catch(() => undefined);
    return off;
  }, [link, reach, tell]);

  /** Whether a sign-in is under way that the remote viewer shows: on a host with no screen of its own. */
  const viewable = reach !== null && session?.state === "awaitingLogin" && session.interactiveViewerAvailable;
  const activeHeadlessRequest =
    viewable && session.activeLoginOrigin !== undefined
      ? (session.pendingLoginRequests ?? []).find((one) => one.origin === session.activeLoginOrigin) ?? null
      : null;
  // On headless hosts, open the remote viewer once per new active login request ID without
  // interrupting an already-open viewer or re-auto-opening after the owner closes it.
  useEffect(() => {
    if (!activeHeadlessRequest || viewerOpen || session?.viewerTokenActive) {
      return;
    }
    const key = viewKey(activeHeadlessRequest);
    if (autoViewed.current.has(key)) {
      return;
    }
    autoViewed.current.add(key);
    setViewerOpen(true);
    // `viewKey` is of the machine named here.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [machineId, activeHeadlessRequest, viewerOpen, session?.viewerTokenActive]);
  // Unmount the remote viewer immediately when disconnected or when manual sign-in ends.
  useEffect(() => {
    if (viewerOpen && !viewable) {
      setViewerOpen(false);
    }
  }, [viewerOpen, viewable]);

  // Clear host-scoped browser warning when switching machines/disconnecting or once browser reaches a clean state.
  useEffect(() => {
    setWarning(null);
  }, [reach]);
  useEffect(() => {
    if (session?.state === "authenticated" || session?.state === "idle") {
      setWarning(null);
    }
  }, [session?.state]);

  /**
   * Asks something of the host's browser, and takes the browser as it answers. Answers why the
   * host did not do it, or `null` when it did or the window has left the reach it was asked on.
   */
  const askBrowser = async (
    request: HostRequest,
    onDone: (session: BrowserAuthSessionView) => void,
    onRefused: (why: string, code: string | null, on: number) => string | null = (why) => why,
  ): Promise<string | null> => {
    const on = reachNow.current;
    if (on === null) {
      return `${label} is not reached`;
    }
    asks.current += 1;
    try {
      const answer = await link.request(request);
      if (on !== reachNow.current) {
        return null;
      }
      if (answer.kind !== "browserAuth") {
        refresh(on);
        return answer.kind === "error" ? onRefused(answer.message, answer.code, on) : onRefused(`the host answered ${answer.kind}`, null, on);
      }
      if (tell(on, answer.session)) {
        setWarning(null);
        onDone(answer.session);
      }
      return null;
    } catch (error) {
      return on === reachNow.current ? errorText(error) : null;
    }
  };

  /** What the Board shows of the sign-ins waited for, and what the person may do about each. */
  const logins: LoginRequests = {
    pending: session?.pendingLoginRequests ?? [],
    hostLabel: label,
    state: session?.state,
    activeLoginOrigin: session?.activeLoginOrigin,
    sameUserNotice: session?.sameUserNotice,
    /**
     * Brings/focuses or reopens the host's CF4 browser for a pending login request (`focus_if_open: true`).
     * On headless hosts, ensures the remote manual browser is open/focused first (reopening it cleanly
     * if the user closed Chrome inside Xvnc) and then opens `BrowserViewerModal`.
     */
    onShowBrowser: (request) =>
      askBrowser({ op: "browserAuthOpen", url: request.url, focus_if_open: true }, (opened) => {
        const on = request.hostLabel || label;
        if (opened.state === "awaitingLogin" && opened.interactiveViewerAvailable) {
          autoViewed.current.add(viewKey(request));
          setViewerOpen(true);
          onSaid(`CF4 browser opened on ${on}. Sign in in the remote viewer, then click Done.`);
        } else {
          onSaid(`CF4 browser shown on ${on}. Sign in there, then click Done.`);
        }
      }),
    /** Completes manual sign-in in one click and hands the browser back to waiting agents (`browserAuthResume`). */
    onDone: () =>
      askBrowser({ op: "browserAuthResume" }, () => onSaid("Sign-in complete: agents resumed with the saved CF4 browser session.")),
    onDismiss: (request) =>
      askBrowser(
        { op: "browserLoginDismiss", request_id: request.id },
        () => onSaid(`Dismissed sign-in request for ${request.origin}.`),
        (why, code, on) => {
          const now = latest.current?.reach === on ? latest.current.session : session;
          const stillPending = (now?.pendingLoginRequests ?? []).some((one) => one.id === request.id);
          // When Dismiss already removed the pending request (e.g. `browser-cleanup-pending`, or a
          // `browserAuthChanged` event unmounted the strip before the error landed), surface the
          // warning in the persistent App banner so it is never lost or prefixed with "Not dismissed".
          if (code === "browser-cleanup-pending" || !stillPending) {
            setWarning(why);
            return null;
          }
          return why;
        },
      ),
  };

  return {
    reach,
    session,
    tell,
    logins,
    warning,
    clearWarning: () => setWarning(null),
    /** Whether the remote viewer is asked for, and whether there is a sign-in for it to show. */
    viewerOpen,
    viewerShown: viewerOpen && viewable,
    closeViewer: () => setViewerOpen(false),
    /** The remote viewer stopped on the reach it was drawn on: the browser is read again, on that reach only. */
    viewerStopped: () => {
      if (reach !== null && reachNow.current === reach) {
        refresh(reach);
      }
    },
  };
}
