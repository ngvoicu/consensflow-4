import { type ReactNode, useEffect, useId, useRef, useState } from "react";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { BrowserAuthState } from "../../bindings/BrowserAuthState";
import type { HostRequest } from "../../bindings/HostRequest";
import type { PersistentBrowserKind } from "../../bindings/PersistentBrowserKind";
import type { Bridge } from "../../host/bridge";
import { Icon, ICONS } from "../parts";
import { newerBrowserAuth, openedWords, sameUserNotice } from "./browserAuth";
import { BrowserViewerModal } from "./BrowserViewerModal";
import { CopySetupAddress, openLabel, ownerStepOf, OwnerStepWords } from "./ownerStep";
import "../../styles/capabilities.css";

/** Each state in a word or two, and the whole of it where there is more to say and nothing for the owner to do (`ownerStep.tsx`). */
const STATES: Record<BrowserAuthState, { name: string; line?: string }> = {
  idle: { name: "Not open", line: "Not open. It opens by itself when an agent needs it." },
  starting: { name: "Opening…" },
  awaitingSetup: { name: "Needs setup" },
  awaitingAllow: { name: "Waiting for Allow" },
  ready: { name: "Connected" },
  disconnected: { name: "Not connected" },
  stopped: { name: "Stopped", line: "Stopped. Agents cannot use it until you open it." },
};

/** The marks of a browser that is the vendor's own, and of one to be careful with: told apart by shape, not by colour alone. */
const VENDOR_SIGNED_MARK = ["M12 3l7 3v5c0 4.6-3 8.4-7 10-4-1.6-7-5.4-7-10V6l7-3Z", "M9 12l2 2 4-4"] as const;
const CAUTION_MARK = ["M12 4 2.5 20h19L12 4Z", "M12 10v4", "M12 17h.01"] as const;

/**
 * Which browser signed-in sessions run in on a host, said the same wherever it is said: the
 * vendor's own signed browser plainly, and in the colour and mark of a warning where there is none
 * they may use. What the host says of it follows in the host's own words: there, what to install,
 * update or clear. Where it says nothing of the vendor's browser, what must be known all the same
 * is said here: that it runs in ConsensFlow's own profile.
 */
export function PersistentBrowserNotice({
  kind,
  label,
  notice,
  hostLabel,
  children,
}: {
  kind: PersistentBrowserKind;
  /** The browser's name, as the host tells it. Of none that may be used, the one the saved profile belongs to. */
  label?: string | undefined;
  /** What the host says of it. */
  notice?: string | undefined;
  hostLabel: string;
  /** What can be done about it right here. */
  children?: ReactNode;
}) {
  const said =
    kind === "vendorSigned"
      ? {
          warns: false,
          lead: label ? `Signed-in sessions use ${label}, a vendor-signed browser.` : "Signed-in sessions use a vendor-signed browser.",
          words: notice ?? "It runs in ConsensFlow's isolated profile, never your personal profiles.",
        }
      : { warns: true, lead: `No browser for signed-in sessions on ${hostLabel}.`, words: notice };
  return (
    <div className="persistent-browser" data-kind={kind} data-tone={said.warns ? "warn" : undefined}>
      <Icon paths={said.warns ? CAUTION_MARK : VENDOR_SIGNED_MARK} />
      <p>
        <strong>{said.lead}</strong>
        {said.words ? ` ${said.words}` : null}
      </p>
      {children}
    </div>
  );
}

type AuthRequest = Extract<HostRequest, { op: "browserAuthStatus" | "browserAuthOpen" | "browserAuthStop" | "browserAuthClear" }>;
type Act = "read" | "open" | "stop" | "clear";

/** One request about this host's CF4 browser: the session the host answers all of them with, or why there is none. */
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
 * This host's shared CF4 browser: one Chrome window that belongs to its owner, with a profile of
 * its own (separate from their personal Chrome). The owner signs in there by hand, and agents of
 * every project on the host work in tabs they open themselves.
 *
 * It says which host it acts on, what state the browser is in and what it waits for its owner to
 * do, opens, connects or shows it, stops it, and clears its saved profile, asked twice. Whether
 * there is anything to stop or to view is told by the browser running, never by its state. It
 * always says, in the host's words or its own, that this is no isolation from the owner's other
 * programs. Where the host tells which browser the sessions run in, it says that too, and what to
 * install, update or clear where there is none. On a host with no screen the window is seen in a
 * remote viewer opened from here.
 *
 * It stands alone: it reads the host browser's state itself and takes what the host tells of it
 * after, never a snapshot older than the one it shows, and needs only the bridge and the host's name.
 */
export function BrowserAuthPanel({
  bridge,
  hostLabel,
  isHeadless = false,
  reach,
  session: hostSession,
  onSession,
  onSaid,
}: {
  bridge: Bridge;
  /** "Local", or the remote machine's name. */
  hostLabel: string;
  /** The host has no screen of its own. */
  isHeadless?: boolean | undefined;
  /** The host reach this panel belongs to (`null` while disconnected); omitted when mounted standalone. */
  reach?: number | null | undefined;
  /** Latest host-level session snapshot for `reach`, when managed by the window. */
  session?: BrowserAuthSessionView | null | undefined;
  /** Reports accepted session snapshots back to the window for `reach`. */
  onSession?: ((reach: number, session: BrowserAuthSessionView) => void) | undefined;
  onSaid?: ((words: string) => void) | undefined;
}) {
  const titleId = useId();
  const managed = reach !== undefined;
  const liveReach: number | null = reach === undefined ? 1 : reach;
  const [localSession, setLocalSession] = useState<BrowserAuthSessionView | null>(() => (liveReach === null ? null : (hostSession ?? null)));
  const [busy, setBusy] = useState<Act | null>(null);
  /** Why the last request came to nothing, in the host's words. */
  const [problem, setProblem] = useState<string | null>(null);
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
  /** Opens the browser, has Chrome ask again, or brings its window to the front: whichever its state calls for. */
  const open = async () => {
    const opened = await run("open", { op: "browserAuthOpen" });
    if (opened !== null) {
      onSaid?.(openedWords(opened, hostLabel));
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
      if (!managed) {
        void read();
      }
    }
    return () => {
      activeContext.current = { bridge: null, reach: null };
    };
  }, [bridge, liveReach, managed]);

  // Reflect fresh host-level snapshots fed from the window on the active reach.
  useEffect(() => {
    if (liveReach === null || hostSession === null || hostSession === undefined) {
      return;
    }
    setLocalSession((was) => newerBrowserAuth(was, hostSession));
  }, [liveReach, hostSession]);

  // What the host tells of its browser by itself: connected, stopped or cleared elsewhere, a request gone.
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
  const step = ownerStepOf(state);
  const idle = liveReach !== null && busy === null && session !== null;
  const running = session?.browserRunning === true;
  const viewable = running && session.interactiveViewerAvailable;
  const unavailable = session?.persistentBrowserKind === "unavailable";
  /** The saved profile is another browser's: clearing it is the way on, and stands beside the words that say so. */
  const clearFirst = unavailable && session.persistentBrowserLabel !== undefined;
  const clearProfile = (
    <button ref={clearButton} type="button" className="danger-button" disabled={!idle || confirming} onClick={() => setConfirming(true)}>
      {busy === "clear" ? "Clearing…" : "Clear saved profile"}
    </button>
  );

  // Unmount the remote viewer immediately whenever the browser ends or the host disconnects.
  useEffect(() => {
    if (viewing && !viewable) {
      setViewing(false);
    }
  }, [viewing, viewable]);

  // The keyboard goes back to what opened the viewer, once the viewer is gone from the page.
  const viewed = useRef(false);
  useEffect(() => {
    if (viewed.current && !viewing) {
      viewerButton.current?.focus();
    }
    viewed.current = viewing;
  }, [viewing]);

  return (
    <section className="browser-auth" aria-labelledby={titleId} aria-busy={busy !== null ? "true" : undefined}>
      <header className="browser-auth-head">
        <h3 id={titleId}>CF4 browser</h3>
        {state !== null ? (
          <span className="browser-auth-state" data-state={state}>
            {STATES[state].name}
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
        One Google Chrome window on {hostLabel} with a profile of its own, separate from your personal Chrome. You sign in there yourself.
      </p>

      <p className="browser-auth-notice">
        <Icon paths={ICONS.info} />
        <span>{session?.sameUserNotice ?? sameUserNotice(hostLabel)}</span>
      </p>
      {/* Where there is no such browser, only what the host says of it is said: the host's refusal says the rest when it is opened. */}
      {session?.persistentBrowserKind !== undefined && (!unavailable || session.persistentBrowserNotice !== undefined) ? (
        <PersistentBrowserNotice
          kind={session.persistentBrowserKind}
          label={session.persistentBrowserLabel}
          notice={session.persistentBrowserNotice}
          hostLabel={hostLabel}
        >
          {clearFirst ? clearProfile : null}
        </PersistentBrowserNotice>
      ) : null}
      {isHeadless && session !== null && !running && !session.interactiveViewerAvailable ? (
        <div className="persistent-browser" data-tone="warn">
          <Icon paths={CAUTION_MARK} />
          <p>
            <strong>
              {hostLabel} has no screen and no interactive remote viewer (Xvnc) is available yet.
            </strong>{" "}
            Install <code>tigervnc-standalone-server</code> on {hostLabel}; ConsensFlow never silently redirects sign-in to your laptop.
          </p>
        </div>
      ) : null}

      {step !== null ? (
        <p className="browser-auth-step" role="status">
          <OwnerStepWords step={step} hostLabel={hostLabel} />
        </p>
      ) : state !== null ? (
        // With no browser it may use, it neither opens by itself nor when it is asked to.
        STATES[state].line !== undefined && !unavailable ? <p className="browser-auth-line">{STATES[state].line}</p> : null
      ) : liveReach === null ? (
        <p className="browser-auth-line" role="status">
          Not connected to {hostLabel}. Waiting to reconnect…
        </p>
      ) : problem === null ? (
        <p className="browser-auth-line" role="status">
          Reading the CF4 browser's state on {hostLabel}…
        </p>
      ) : null}
      {viewable ? <p className="browser-auth-line">{hostLabel} has no screen: open the remote viewer to see the browser's window.</p> : null}

      {problem !== null ? (
        <p className="browser-auth-problem" role="alert">
          {problem}
        </p>
      ) : null}

      <div className="browser-auth-actions">
        {step === "awaitingSetup" ? <CopySetupAddress /> : null}
        <button
          type="button"
          // The one thing to do next: not opening what the host says cannot open, nor what only the viewer shows.
          className={unavailable || (viewable && state !== "disconnected") ? "quiet-button" : "primary-button"}
          disabled={!idle}
          onClick={() => void open()}
        >
          {openLabel(state, busy === "open")}
        </button>
        {viewable ? (
          <button ref={viewerButton} type="button" className={state === "disconnected" ? "quiet-button" : "primary-button"} disabled={!idle} onClick={() => setViewing(true)}>
            Open remote viewer
          </button>
        ) : null}
        <button
          type="button"
          className="quiet-button"
          disabled={!idle || !running}
          title="Stops the browser and any viewer. The saved profile is kept."
          onClick={() => void run("stop", { op: "browserAuthStop" }, `CF4 browser stopped on ${hostLabel}. The saved profile is kept.`)}
        >
          {busy === "stop" ? "Stopping…" : "Stop"}
        </button>
        {clearFirst ? null : clearProfile}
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
            Delete the saved CF4 browser profile on {hostLabel}? The browser is stopped, and saved sign-ins and saved browser downloads are removed for all projects on this host. This also resets Chrome's remote debugging switch, so the one-time setup runs again.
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

      {viewing && viewable ? (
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
