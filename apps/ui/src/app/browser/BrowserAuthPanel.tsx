import { useEffect, useId, useRef, useState } from "react";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { BrowserAuthState } from "../../bindings/BrowserAuthState";
import type { HostRequest } from "../../bindings/HostRequest";
import type { PersistentBrowserKind } from "../../bindings/PersistentBrowserKind";
import type { Bridge } from "../../host/bridge";
import { Icon, ICONS } from "../parts";
import { displaySafeUrl, newerBrowserAuth } from "./browserAuth";
import { BrowserViewerModal } from "./BrowserViewerModal";
import "../../styles/capabilities.css";

const STATES: Record<BrowserAuthState, string> = {
  idle: "Idle",
  awaitingLogin: "Awaiting sign-in",
  authenticated: "Authenticated",
  expired: "Expired",
  stopped: "Stopped",
};

/** Exactly what ConsensFlow holds back while the owner signs in. */
const PAUSED = "Authenticated CF4 automation, captures, tracing, and diagnostics are paused while you sign in (isolated sessions stay available).";

/** Said where the host sends no notice of its own: host-shared scope, what is paused, and what is not promised. */
const sameUserNotice = (hostLabel: string) =>
  `Saved logins in the CF4 browser are shared across projects on ${hostLabel}. While you sign in, ConsensFlow pauses authenticated browser automation, captures, tracing, and diagnostics on this host (isolated disposable sessions stay available). This is not operating-system isolation: other programs running as your user on ${hostLabel} could still read the browser's profile or see its window.`;

/** The marks of a browser that is the vendor's own, and of one to be careful with: told apart by shape, not by colour alone. */
const VENDOR_SIGNED_MARK = ["M12 3l7 3v5c0 4.6-3 8.4-7 10-4-1.6-7-5.4-7-10V6l7-3Z", "M9 12l2 2 4-4"] as const;
const CAUTION_MARK = ["M12 4 2.5 20h19L12 4Z", "M12 10v4", "M12 17h.01"] as const;

/**
 * Which browser signed-in sessions run in on a host, said the same wherever it is said: the
 * vendor's own signed browser plainly, and in the colour and mark of a warning where it is Chrome
 * for Testing (for trusted content only) or where there is none. What the host says of it follows
 * in the host's own words. Where it says nothing, what must be known all the same is said here:
 * that the vendor's browser runs in ConsensFlow's own profile, and what Chrome for Testing lacks.
 */
export function PersistentBrowserNotice({
  kind,
  label,
  notice,
  hostLabel,
}: {
  kind: PersistentBrowserKind;
  /** The browser's name, as the host tells it. */
  label?: string | undefined;
  /** What the host says of it. */
  notice?: string | undefined;
  hostLabel: string;
}) {
  const said =
    kind === "vendorSigned"
      ? {
          warns: false,
          lead: label ? `Signed-in sessions use ${label}, a vendor-signed browser.` : "Signed-in sessions use a vendor-signed browser.",
          words: notice ?? "It runs in ConsensFlow's isolated profile, never your personal profiles.",
        }
      : kind === "cftTrustedOnly"
        ? {
            warns: true,
            lead: `${label ?? "Chrome for Testing"}: trusted content only.`,
            words: notice ?? `It gets no vendor auto-updates. Install a signed production browser (Chrome, Edge or Brave) on ${hostLabel} for general real-account browsing.`,
          }
        : { warns: true, lead: `No browser for signed-in sessions on ${hostLabel}.`, words: notice };
  return (
    <p className="persistent-browser" data-kind={kind} data-tone={said.warns ? "warn" : undefined}>
      <Icon paths={said.warns ? CAUTION_MARK : VENDOR_SIGNED_MARK} />
      <span>
        <strong>{said.lead}</strong>
        {said.words ? ` ${said.words}` : null}
      </span>
    </p>
  );
}

type AuthRequest = Extract<HostRequest, { op: "browserAuthStatus" | "browserAuthOpen" | "browserAuthResume" | "browserAuthStop" | "browserAuthClear" }>;
type Act = "read" | "open" | "resume" | "stop" | "clear";

/** One request about this host's CF4 browser: the session the host answers all five with, or why there is none. */
async function tell(bridge: Bridge, request: AuthRequest): Promise<{ ok: true; session: BrowserAuthSessionView } | { ok: false; why: string }> {
  try {
    const answer = await bridge.request(request);
    if (answer.kind === "browserAuth") {
      return { ok: true, session: answer.session };
    }
    return { ok: false, why: answer.kind === "error" ? answer.message : `the host answered ${answer.kind}` };
  } catch (error) {
    return { ok: false, why: error instanceof Error ? error.message : String(error) };
  }
}

/**
 * This host's shared CF4 browser: a single persistent profile kept on the host (separate from the
 * owner's personal Chrome) in which the owner signs in by hand and projects on the host share
 * saved logins with one active agent at a time.
 *
 * It says which host it acts on and what state the browser is in, opens it for sign-in, hands
 * it back to agents (Resume agent), stops it, and clears its saved profile, asked twice.
 * While the owner signs in it says what ConsensFlow pauses and that saved logins are shared
 * across projects on this host, and it always says, in the host's words or its own, that this is
 * no isolation from the owner's other programs. Where the host tells which browser the sessions
 * run in, it says that too: Chrome for Testing as a warning. On a host with no screen the sign-in
 * happens in a remote viewer opened from here.
 *
 * Shown for an agent's sign-in request, it starts on the page the agent asked for (`initialUrl`)
 * and opens the browser there by itself, once (`autoOpen`): the remote viewer too, where the host
 * has no screen. Of that page it shows the site and the path only. Its query and fragment may
 * carry what is not to be shown, and are kept to open it with until another page is typed.
 *
 * It stands alone: it reads the host browser's state itself and takes what the host tells of it
 * after, never a snapshot older than the one it shows, and needs only the bridge and the host's name.
 */
export function BrowserAuthPanel({
  bridge,
  hostLabel,
  isHeadless = false,
  supported = true,
  reach,
  session: hostSession,
  onSession,
  initialUrl = "",
  autoOpen = false,
  onSaid,
}: {
  bridge: Bridge;
  /** "Local", or the remote machine's name. */
  hostLabel: string;
  /** The host has no screen of its own. */
  isHeadless?: boolean | undefined;
  /** Whether the host knows the CF4 browser. One that does not is asked nothing. */
  supported?: boolean | undefined;
  /** The host reach this panel belongs to (`null` while disconnected); omitted when mounted standalone. */
  reach?: number | null | undefined;
  /** Latest host-level session snapshot for `reach`, when managed by the window. */
  session?: BrowserAuthSessionView | null | undefined;
  /** Reports accepted session snapshots back to the window for `reach`. */
  onSession?: ((reach: number, session: BrowserAuthSessionView) => void) | undefined;
  /** The start page it is opened on, shown without its query and fragment. */
  initialUrl?: string | undefined;
  /** Opens the browser on the start page when first shown, without being pressed. */
  autoOpen?: boolean | undefined;
  onSaid?: ((words: string) => void) | undefined;
}) {
  const titleId = useId();
  const urlId = useId();
  const launchHintId = useId();
  const managed = reach !== undefined;
  const liveReach: number | null = reach === undefined ? 1 : reach;
  const [localSession, setLocalSession] = useState<BrowserAuthSessionView | null>(() => (liveReach === null ? null : (hostSession ?? null)));
  const [busy, setBusy] = useState<Act | null>(null);
  /** Why the last request came to nothing, in the host's words. */
  const [problem, setProblem] = useState<string | null>(null);
  /** The whole page asked for, its query with it: opened, and never shown. Let go of once another page is typed. */
  const [launchUrl, setLaunchUrl] = useState(() => initialUrl.trim());
  const [url, setUrl] = useState(() => displaySafeUrl(launchUrl));
  const [confirming, setConfirming] = useState(false);
  const [viewing, setViewing] = useState(false);
  const clearButton = useRef<HTMLButtonElement>(null);
  const viewerButton = useRef<HTMLButtonElement>(null);
  /** Current live `(bridge, reach)` pair; answers/events for any prior pair are dropped immediately. */
  const activeContext = useRef<{ bridge: Bridge | null; reach: number | null }>({ bridge: null, reach: null });
  /** Synchronously tracks the newest accepted snapshot on the current reach so stale in-flight replies never drive side effects. */
  const latestSession = useRef<BrowserAuthSessionView | null>(liveReach === null ? null : (hostSession ?? null));
  const onSessionNow = useRef(onSession);
  onSessionNow.current = onSession;
  /** How many times the host was asked to do something: `refresh` yields to whatever was asked after it. */
  const asked = useRef(0);
  /** The browser was opened by itself already: only once, however often the panel's effects run. */
  const autoOpened = useRef(false);

  // Keep synchronous snapshot aligned when the window feeds a newer snapshot for the live reach.
  const syncedReach = useRef<number | null>(liveReach);
  if (syncedReach.current !== liveReach) {
    syncedReach.current = liveReach;
    latestSession.current = liveReach === null ? null : (hostSession ?? null);
  } else if (liveReach !== null && hostSession !== null && hostSession !== undefined) {
    latestSession.current = newerBrowserAuth(latestSession.current, hostSession);
  }

  /** Takes what the host answers or tells on `expectedReach`, returning `true` iff accepted as current. */
  const take = (next: BrowserAuthSessionView, expectedReach: number | null): boolean => {
    if (expectedReach === null || activeContext.current.bridge !== bridge || activeContext.current.reach !== expectedReach) {
      return false;
    }
    const current = latestSession.current;
    if (current !== null && next.updatedAtMs < current.updatedAtMs) {
      return false;
    }
    latestSession.current = next;
    setLocalSession(next);
    if (managed) {
      onSessionNow.current?.(expectedReach, next);
    }
    return true;
  };

  /** Asks the host for one thing, returning the accepted session or `null` if refused, disconnected, or superseded by a newer snapshot. */
  const run = async (act: Act, request: AuthRequest, done?: string): Promise<BrowserAuthSessionView | null> => {
    const reqReach = activeContext.current.reach;
    if (reqReach === null) {
      return null;
    }
    asked.current += 1;
    setBusy(act);
    setProblem(null);
    setConfirming(false);
    const answer = await tell(bridge, request);
    if (activeContext.current.bridge !== bridge || activeContext.current.reach !== reqReach) {
      return null;
    }
    setBusy(null);
    if (!answer.ok) {
      setProblem(answer.why);
      if (act !== "read") {
        void refresh();
      }
      return null;
    }
    if (!take(answer.session, reqReach)) {
      return null;
    }
    if (done !== undefined) {
      onSaid?.(done);
    }
    return answer.session;
  };
  const read = () => run("read", { op: "browserAuthStatus" });
  /** Opens the browser, on the page asked for or the one typed since. `thenView` goes on to the remote viewer where the host has no screen. */
  const open = async (thenView = false) => {
    const reqReach = activeContext.current.reach;
    if (reqReach === null) {
      return;
    }
    const page = launchUrl || url.trim();
    const opened = await run("open", { op: "browserAuthOpen", ...(page === "" ? {} : { url: page }) }, `CF4 browser opened on ${hostLabel}. Sign in, then resume the agent.`);
    if (
      thenView &&
      opened !== null &&
      activeContext.current.bridge === bridge &&
      activeContext.current.reach === reqReach &&
      latestSession.current?.state === "awaitingLogin" &&
      opened.interactiveViewerAvailable
    ) {
      setViewing(true);
    }
  };
  /** Reads the state again without holding the panel, as after the viewer stopped: nothing waits for it. */
  const refresh = async () => {
    const reqReach = activeContext.current.reach;
    if (reqReach === null) {
      return;
    }
    const turn = asked.current;
    const answer = await tell(bridge, { op: "browserAuthStatus" });
    if (answer.ok && activeContext.current.bridge === bridge && activeContext.current.reach === reqReach && asked.current === turn) {
      take(answer.session, reqReach);
    }
  };

  useEffect(() => {
    activeContext.current = { bridge, reach: liveReach };
    asked.current += 1;
    setBusy(null);
    setConfirming(false);
    setProblem(null);
    setViewing(false);
    if (liveReach === null) {
      latestSession.current = null;
      setLocalSession(null);
    } else {
      const seeded = hostSession ?? null;
      latestSession.current = seeded;
      setLocalSession(seeded);
      if (supported && autoOpen && !autoOpened.current) {
        autoOpened.current = true;
        void open(true);
      } else if (supported && !managed) {
        void read();
      }
    }
    return () => {
      activeContext.current = { bridge: null, reach: null };
    };
    // Reach transitions reset stale session/viewer while preserving typed URL and never re-auto-opening.
  }, [bridge, supported, liveReach, managed]);

  // Reflect fresh host-level snapshots fed from the window on the active reach.
  useEffect(() => {
    if (liveReach === null || hostSession === null || hostSession === undefined) {
      return;
    }
    setLocalSession((was) => newerBrowserAuth(was, hostSession));
  }, [liveReach, hostSession]);

  // What the host tells of its browser by itself: a sign-in resumed or cleared elsewhere, a request gone.
  useEffect(
    () =>
      bridge.onEvent((event) => {
        if (event.event === "browserAuthChanged") {
          take(event.session, activeContext.current.reach);
        }
      }),
    [bridge],
  );

  const session = liveReach === null ? null : hostSession !== undefined && hostSession !== null ? (localSession === null ? hostSession : newerBrowserAuth(localSession, hostSession)) : localSession;
  const state = session?.state ?? null;
  const idle = liveReach !== null && busy === null && session !== null;
  const awaiting = state === "awaitingLogin";
  const running = awaiting || state === "authenticated" || state === "expired" || session?.viewerTokenActive === true;

  // Unmount the remote viewer immediately whenever sign-in ends or the host disconnects.
  useEffect(() => {
    if (viewing && (liveReach === null || !awaiting)) {
      setViewing(false);
    }
  }, [viewing, liveReach, awaiting]);

  // The keyboard goes back to what opened the viewer, once the viewer is gone from the page.
  const viewed = useRef(false);
  useEffect(() => {
    if (viewed.current && !viewing) {
      viewerButton.current?.focus();
    }
    viewed.current = viewing;
  }, [viewing]);

  if (!supported) {
    return (
      <section className="browser-auth" aria-labelledby={titleId}>
        <header className="browser-auth-head">
          <h3 id={titleId}>CF4 browser</h3>
          <span className="browser-host">Host: {hostLabel}</span>
        </header>
        <p className="browser-auth-line" data-tone="warn">
          The host on {hostLabel} is too old for the CF4 browser. Update it, then open this again.
        </p>
      </section>
    );
  }

  return (
    <section className="browser-auth" aria-labelledby={titleId} aria-busy={busy !== null ? "true" : undefined}>
      <header className="browser-auth-head">
        <h3 id={titleId}>CF4 browser</h3>
        {state !== null ? (
          <span className="browser-auth-state" data-state={state}>
            {STATES[state] ?? state}
          </span>
        ) : null}
        <span className="browser-host">
          Host: {hostLabel}
          {isHeadless ? " (no screen)" : ""}
        </span>
        <button type="button" className="link-button" disabled={liveReach === null || busy !== null} onClick={() => void read()}>
          {busy === "read" ? "Reading…" : "Refresh"}
        </button>
      </header>
      <p className="dialog-help">
        A single CF4 browser profile on {hostLabel}, separate from your personal Chrome. You sign in yourself, and saved logins are shared across projects on this host (one active agent at a time, with a fresh session boundary between projects).
      </p>

      <p className="browser-auth-notice">
        <Icon paths={ICONS.info} />
        <span>{session?.sameUserNotice ?? sameUserNotice(hostLabel)}</span>
      </p>
      {/* Where there is no such browser, only what the host says of it is said: the host's refusal says the rest when it is opened. */}
      {session?.persistentBrowserKind !== undefined && (session.persistentBrowserKind !== "unavailable" || session.persistentBrowserNotice !== undefined) ? (
        <PersistentBrowserNotice
          kind={session.persistentBrowserKind}
          label={session.persistentBrowserLabel}
          notice={session.persistentBrowserNotice}
          hostLabel={hostLabel}
        />
      ) : null}

      {awaiting ? (
        <div className="browser-auth-signin" role="status">
          <p>
            <strong>{PAUSED}</strong>{" "}
            {session?.interactiveViewerAvailable
              ? `${hostLabel} has no screen: open the remote viewer and sign in there.`
              : isHeadless
                ? `${hostLabel} has no screen and no interactive remote viewer (Xvnc) is available yet. Install tigervnc-standalone-server on ${hostLabel}; ConsensFlow never silently redirects sign-in to your laptop.`
                : `Sign in in the browser window on ${hostLabel}.`}{" "}
            Saved logins are shared across projects on {hostLabel}. When you are done, resume the agent.
          </p>
          <div className="browser-auth-actions">
            <button
              type="button"
              className="primary-button"
              disabled={!idle}
              onClick={() => void run("resume", { op: "browserAuthResume" }, "Sign-in handed back: agents resume with the saved CF4 browser session.")}
            >
              {busy === "resume" ? "Resuming…" : "Resume agent"}
            </button>
            {session?.interactiveViewerAvailable ? (
              <button ref={viewerButton} type="button" className="quiet-button" disabled={!idle} onClick={() => setViewing(true)}>
                Open remote viewer
              </button>
            ) : null}
          </div>
        </div>
      ) : state === "expired" ? (
        <p className="browser-auth-line" data-tone="warn" role="status">
          <strong>The saved sign-in has expired.</strong> Open the CF4 browser again and sign in to renew it. Until then agents work signed out.
        </p>
      ) : state === "authenticated" ? (
        <p className="browser-auth-line" data-tone="ok">
          Signed in. Saved logins are shared across projects on {hostLabel} for as long as each site allows.
        </p>
      ) : state === "stopped" ? (
        <p className="browser-auth-line">Not running. The saved profile is kept on {hostLabel}.</p>
      ) : state === "idle" ? (
        <p className="browser-auth-line">Not opened yet on {hostLabel}.</p>
      ) : liveReach === null ? (
        <p className="browser-auth-line" role="status">
          Not connected to {hostLabel}. Waiting to reconnect…
        </p>
      ) : problem === null ? (
        <p className="browser-auth-line" role="status">
          Reading the CF4 browser's state on {hostLabel}…
        </p>
      ) : null}

      {problem !== null ? (
        <p className="browser-auth-problem" role="alert">
          {problem}
        </p>
      ) : null}

      <div className="browser-auth-open">
        <label htmlFor={urlId}>Start page (optional)</label>
        <input
          id={urlId}
          name="browserAuthUrl"
          value={url}
          inputMode="url"
          placeholder="https://"
          autoComplete="off"
          spellCheck={false}
          disabled={busy !== null}
          aria-describedby={launchUrl !== "" ? launchHintId : undefined}
          onChange={(event) => {
            // Another page than the one asked for: what is typed is all that is opened.
            setLaunchUrl("");
            setUrl(event.target.value);
          }}
          onKeyDown={(event) => {
            // No form of its own: it may stand inside another's.
            if (event.key === "Enter") {
              event.preventDefault();
              if (idle) {
                void open();
              }
            }
          }}
        />
        <button type="button" className={awaiting ? "quiet-button" : "primary-button"} disabled={!idle} onClick={() => void open()}>
          {busy === "open" ? "Opening…" : "Open CF4 browser"}
        </button>
        {launchUrl !== "" ? (
          <p id={launchHintId} className="dialog-help">
            Opens the page the agent asked for. What follows “?” or “#” in its address is not shown. Type another page to open that instead.
          </p>
        ) : null}
      </div>

      <div className="browser-auth-actions">
        <button
          type="button"
          className="quiet-button"
          disabled={!idle || !running}
          title="Stops the browser and any viewer. The saved profile is kept."
          onClick={() => void run("stop", { op: "browserAuthStop" }, `CF4 browser stopped on ${hostLabel}. The saved profile is kept.`)}
        >
          {busy === "stop" ? "Stopping…" : "Stop"}
        </button>
        <button ref={clearButton} type="button" className="danger-button" disabled={!idle || confirming} onClick={() => setConfirming(true)}>
          {busy === "clear" ? "Clearing…" : "Clear saved profile"}
        </button>
      </div>
      {confirming ? (
        <div
          className="browser-auth-confirm"
          role="alert"
          onKeyDown={(event) => {
            if (event.key === "Escape") {
              // Takes back the question, not the dialog this may stand in.
              event.preventDefault();
              event.stopPropagation();
              setConfirming(false);
              clearButton.current?.focus();
            }
          }}
        >
          <span>
            Delete the saved CF4 browser profile on {hostLabel}? The browser is stopped and saved sign-ins are removed for all projects on this host.
          </span>
          <button
            type="button"
            className="quiet-button"
            autoFocus
            onClick={() => {
              setConfirming(false);
              clearButton.current?.focus();
            }}
          >
            Cancel
          </button>
          <button
            type="button"
            className="danger-button"
            onClick={() => void run("clear", { op: "browserAuthClear" }, `CF4 browser profile cleared on ${hostLabel}.`)}
          >
            Delete profile
          </button>
        </div>
      ) : null}

      {viewing && liveReach !== null && awaiting ? (
        <BrowserViewerModal
          bridge={bridge}
          hostLabel={hostLabel}
          onClose={() => setViewing(false)}
          // The viewer's stop may have changed what the host holds; ignore stops from a prior reach.
          onStopped={() => {
            if (activeContext.current.reach === liveReach) {
              void refresh();
            }
          }}
        />
      ) : null}
    </section>
  );
}
