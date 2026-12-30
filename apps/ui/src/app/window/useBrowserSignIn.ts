import { useCallback, useEffect, useRef, useState } from "react";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { BrowserLoginRequestView } from "../../bindings/BrowserLoginRequestView";
import type { HostRequest } from "../../bindings/HostRequest";
import type { Link } from "../../host/link";
import { errorText } from "../../host/updates";
import type { LoginRequests } from "../Board";
import { newerBrowserAuth, openedWords } from "../browser";
import { useLatest } from "../hooks";
import { type Host, useHostReach } from "./useHost";

/** The browser as the host told of it, and the reach it was told on. */
interface Told {
  session: BrowserAuthSessionView;
  reach: number;
}

export type BrowserSignIn = ReturnType<typeof useBrowserSignIn>;

/**
 * The host's CF4 browser, for what it waits for its owner to do and for who waits for a sign-in
 * in it: every project on the host shares it. Known only on the reach it was told on. A host that
 * is gone, not answering or being left has nothing waiting that could be opened or dismissed.
 */
export function useBrowserSignIn({ link, host, onSaid }: { link: Link; host: Host; onSaid: (words: string) => void }) {
  const { machineId, label } = host;
  const reach = useHostReach(host, !host.leaving);
  const reachNow = useLatest(reach);
  const [told, setTold] = useState<Told | null>(null);
  const session = told?.reach === reach ? told.session : null;
  const latest = useRef<Told | null>(null);
  if (latest.current?.reach !== reach) {
    latest.current = null;
  }
  const asks = useRef(0);
  const [viewerOpen, setViewerOpen] = useState(false);
  /** A browser that did not end when it was stopped: its card is gone by then, so the window says it. */
  const [warning, setWarning] = useState<string | null>(null);
  /** Login requests the remote viewer has opened for by itself, or was open for already, in this window. */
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

  /** Whether there is a browser window that only the remote viewer shows: on a host with no screen of its own. */
  const viewable = reach !== null && session?.browserRunning === true && session.interactiveViewerAvailable;
  const pending = session?.pendingLoginRequests;
  const viewerShows = viewerOpen || session?.viewerTokenActive === true;
  // On headless hosts, open the remote viewer once per new login request ID, without interrupting
  // an already-open viewer or opening it again after the owner closes it.
  useEffect(() => {
    if (!viewable) {
      return;
    }
    const fresh = (pending ?? []).map(viewKey).filter((key) => !autoViewed.current.has(key));
    for (const key of fresh) {
      autoViewed.current.add(key);
    }
    if (fresh.length > 0 && !viewerShows) {
      setViewerOpen(true);
    }
    // `viewKey` is of the machine named here.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [machineId, viewable, pending, viewerShows]);
  // Unmount the remote viewer immediately when disconnected or when the browser ends.
  useEffect(() => {
    if (viewerOpen && !viewable) {
      setViewerOpen(false);
    }
  }, [viewerOpen, viewable]);

  // Clear the warning when switching machines or disconnecting, and once the browser has ended or works again.
  useEffect(() => {
    setWarning(null);
  }, [reach]);
  useEffect(() => {
    if (session?.browserRunning === false || session?.state === "ready") {
      setWarning(null);
    }
  }, [session?.browserRunning, session?.state]);

  /**
   * Asks something of the host's browser, and takes the browser as it answers. Answers why the
   * host did not do it, or `null` when it did or the window has left the reach it was asked on.
   */
  const askBrowser = async (
    request: HostRequest,
    onDone: (session: BrowserAuthSessionView) => void,
    onRefused: (why: string, code: string | null) => string | null = (why) => why,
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
        return answer.kind === "error" ? onRefused(answer.message, answer.code) : onRefused(`the host answered ${answer.kind}`, null);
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

  /** What the Board shows of the browser and of the sign-ins waited for, and what the person may do about each. */
  const logins: LoginRequests = {
    pending: pending ?? [],
    hostLabel: label,
    state: session?.state,
    sameUserNotice: session?.sameUserNotice,
    onShowBrowser: (request) =>
      askBrowser({ op: "browserAuthOpen", ...(request ? { request_id: request.id } : {}) }, (opened) => {
        const inViewer = opened.browserRunning && opened.interactiveViewerAvailable;
        if (inViewer) {
          setViewerOpen(true);
        }
        const words = openedWords(opened, request?.hostLabel || label);
        onSaid(request && opened.state === "ready" ? `${words} Sign in ${inViewer ? "in the remote viewer" : "there"}, then click Done.` : words);
      }),
    onStop: () =>
      askBrowser(
        { op: "browserAuthStop" },
        () => onSaid(`CF4 browser stopped on ${label}. The saved profile is kept.`),
        (why, code) => {
          if (code !== "browser-cleanup-pending") {
            return why;
          }
          setWarning(why);
          return null;
        },
      ),
    onDone: (request) =>
      askBrowser({ op: "browserLoginDone", request_id: request.id }, () => onSaid(`Sign-in done: the agents waiting for ${request.origin} are told.`)),
    onDismiss: (request) =>
      askBrowser({ op: "browserLoginDismiss", request_id: request.id }, () => onSaid(`Dismissed sign-in request for ${request.origin}.`)),
  };

  return {
    reach,
    session,
    tell,
    logins,
    warning,
    clearWarning: () => setWarning(null),
    /** Whether the remote viewer is asked for, and whether there is a browser for it to show. */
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
