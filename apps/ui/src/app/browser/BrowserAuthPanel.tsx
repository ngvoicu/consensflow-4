import { useEffect, useId, useRef, useState } from "react";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { BrowserAuthState } from "../../bindings/BrowserAuthState";
import type { HostRequest } from "../../bindings/HostRequest";
import type { Bridge } from "../../host/bridge";
import { Icon, ICONS } from "../parts";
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
 * no isolation from the owner's other programs. On a host with no screen the sign-in happens in a
 * remote viewer opened from here.
 *
 * It stands alone: it reads the host browser's state itself, and needs only the bridge and the
 * host's name.
 */
export function BrowserAuthPanel({
  bridge,
  hostLabel,
  isHeadless = false,
  supported = true,
  onSaid,
}: {
  bridge: Bridge;
  /** "Local", or the remote machine's name. */
  hostLabel: string;
  /** The host has no screen of its own. */
  isHeadless?: boolean | undefined;
  /** Whether the host knows the CF4 browser. One that does not is asked nothing. */
  supported?: boolean | undefined;
  onSaid?: ((words: string) => void) | undefined;
}) {
  const titleId = useId();
  const urlId = useId();
  const [session, setSession] = useState<BrowserAuthSessionView | null>(null);
  const [busy, setBusy] = useState<Act | null>(null);
  /** Why the last request came to nothing, in the host's words. */
  const [problem, setProblem] = useState<string | null>(null);
  const [url, setUrl] = useState("");
  const [confirming, setConfirming] = useState(false);
  const [viewing, setViewing] = useState(false);
  const clearButton = useRef<HTMLButtonElement>(null);
  const viewerButton = useRef<HTMLButtonElement>(null);
  /** The bridge this panel shows now: an answer from a prior bridge, or to a panel that has gone, is dropped. */
  const activeBridge = useRef<Bridge | null>(null);
  /** How many times the host was asked to do something: `refresh` yields to whatever was asked after it. */
  const asked = useRef(0);

  const run = async (act: Act, request: AuthRequest, done?: string) => {
    asked.current += 1;
    setBusy(act);
    setProblem(null);
    setConfirming(false);
    const answer = await tell(bridge, request);
    if (activeBridge.current !== bridge) {
      return;
    }
    setBusy(null);
    if (!answer.ok) {
      setProblem(answer.why);
      if (act !== "read") {
        void refresh();
      }
      return;
    }
    setSession(answer.session);
    if (done !== undefined) {
      onSaid?.(done);
    }
  };
  const read = () => run("read", { op: "browserAuthStatus" });
  /** Reads the state again without holding the panel, as after the viewer stopped: nothing waits for it. */
  const refresh = async () => {
    const turn = asked.current;
    const answer = await tell(bridge, { op: "browserAuthStatus" });
    if (answer.ok && activeBridge.current === bridge && asked.current === turn) {
      setSession(answer.session);
    }
  };

  useEffect(() => {
    activeBridge.current = bridge;
    setSession(null);
    setViewing(false);
    if (supported) {
      void read();
    }
    return () => {
      activeBridge.current = null;
    };
    // `read` asks through the same `bridge` this runs for.
  }, [bridge, supported]);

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

  const state = session?.state ?? null;
  const idle = busy === null && session !== null;
  const awaiting = state === "awaitingLogin";
  const running = awaiting || state === "authenticated" || state === "expired" || session?.viewerTokenActive === true;
  const start = url.trim();
  const open = () =>
    void run(
      "open",
      { op: "browserAuthOpen", ...(start === "" ? {} : { url: start }) },
      `CF4 browser opened on ${hostLabel}. Sign in, then resume the agent.`,
    );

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
        <button type="button" className="link-button" disabled={busy !== null} onClick={() => void read()}>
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
          onChange={(event) => setUrl(event.target.value)}
          onKeyDown={(event) => {
            // No form of its own: it may stand inside another's.
            if (event.key === "Enter") {
              event.preventDefault();
              if (idle) {
                open();
              }
            }
          }}
        />
        <button type="button" className={awaiting ? "quiet-button" : "primary-button"} disabled={!idle} onClick={open}>
          {busy === "open" ? "Opening…" : "Open CF4 browser"}
        </button>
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

      {viewing ? (
        <BrowserViewerModal
          bridge={bridge}
          hostLabel={hostLabel}
          onClose={() => setViewing(false)}
          // The viewer's stop may have changed what the host holds.
          onStopped={() => void refresh()}
        />
      ) : null}
    </section>
  );
}
