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
const PAUSED = "CF4 automation, captures, tracing, and diagnostics are paused while you sign in.";

/** Said where the host sends no notice of its own: what is paused, and what is not promised. */
const sameUserNotice = (hostLabel: string) =>
  `While you sign in, ConsensFlow pauses its browser automation, captures, tracing and diagnostics for this project. This is not operating-system isolation: other programs running as your user on ${hostLabel} could still read the browser's profile or see its window.`;

type AuthRequest = Extract<HostRequest, { op: "browserAuthStatus" | "browserAuthOpen" | "browserAuthResume" | "browserAuthStop" | "browserAuthClear" }>;
type Act = "read" | "open" | "resume" | "stop" | "clear";

/** One request about the project's CF4 browser: the session the host answers all five with, or why there is none. */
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
 * One project's CF4 browser: the browser ConsensFlow keeps on a host for that project, with a
 * profile of its own, in which the owner signs in by hand and agents then work signed in.
 *
 * It says which host it acts on and what state the browser is in, opens it for sign-in, hands
 * it back to the agents (Resume agent), stops it, and clears its saved profile, asked twice.
 * While the owner signs in it says what ConsensFlow pauses, and it always says, in the host's
 * words or its own, that this is no isolation from the owner's other programs. On a host with
 * no screen the sign-in happens in a remote viewer opened from here.
 *
 * It stands alone: it reads the browser's state itself, and needs only the bridge, the project
 * and the host's name.
 */
export function BrowserAuthPanel({
  bridge,
  projectSlug,
  hostLabel,
  isHeadless = false,
  supported = true,
  onSaid,
}: {
  bridge: Bridge;
  projectSlug: string;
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
  /** The project this panel shows now: an answer about another, or to a panel that has gone, is dropped. */
  const shown = useRef<string | null>(null);
  /** How many times the host was asked to do something: `refresh` yields to whatever was asked after it. */
  const asked = useRef(0);

  const run = async (act: Act, request: AuthRequest, done?: string) => {
    asked.current += 1;
    setBusy(act);
    setProblem(null);
    setConfirming(false);
    const answer = await tell(bridge, request);
    if (shown.current !== request.project_slug) {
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
  const read = () => run("read", { op: "browserAuthStatus", project_slug: projectSlug });
  /** Reads the state again without holding the panel, as after the viewer stopped: nothing waits for it. */
  const refresh = async () => {
    const turn = asked.current;
    const answer = await tell(bridge, { op: "browserAuthStatus", project_slug: projectSlug });
    if (answer.ok && shown.current === projectSlug && asked.current === turn) {
      setSession(answer.session);
    }
  };

  useEffect(() => {
    shown.current = projectSlug;
    setSession(null);
    setViewing(false);
    if (supported) {
      void read();
    }
    return () => {
      shown.current = null;
    };
    // `read` asks through the same `bridge`, about the same project, this runs for.
  }, [bridge, projectSlug, supported]);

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
    void run("open", { op: "browserAuthOpen", project_slug: projectSlug, ...(start === "" ? {} : { url: start }) }, `CF4 browser opened on ${hostLabel}. Sign in, then resume the agent.`);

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
        A browser ConsensFlow keeps on {hostLabel} for this project alone, with its own saved profile. You sign in yourself, and the agents of this
        project then work signed in, with no further prompts.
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
            When you are done, resume the agent.
          </p>
          <div className="browser-auth-actions">
            <button type="button" className="primary-button" disabled={!idle} onClick={() => void run("resume", { op: "browserAuthResume", project_slug: projectSlug }, "Sign-in handed back: agents resume with the saved CF4 browser session.")}>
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
          Signed in. Agents of this project reuse the saved session for as long as each site allows.
        </p>
      ) : state === "stopped" ? (
        <p className="browser-auth-line">Not running. The saved profile is kept on {hostLabel}.</p>
      ) : state === "idle" ? (
        <p className="browser-auth-line">Not opened yet for this project.</p>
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
          onClick={() => void run("stop", { op: "browserAuthStop", project_slug: projectSlug }, `CF4 browser stopped on ${hostLabel}. The saved profile is kept.`)}
        >
          {busy === "stop" ? "Stopping…" : "Stop"}
        </button>
        <button ref={clearButton} type="button" className="danger-button" disabled={!idle || confirming} onClick={() => setConfirming(true)}>
          {busy === "clear" ? "Clearing…" : "Clear local profile"}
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
            Delete this project's saved CF4 browser profile on {hostLabel}? The browser is stopped and every sign-in kept in it is lost.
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
            onClick={() => void run("clear", { op: "browserAuthClear", project_slug: projectSlug }, `CF4 browser profile cleared on ${hostLabel}.`)}
          >
            Delete profile
          </button>
        </div>
      ) : null}

      {viewing ? (
        <BrowserViewerModal
          bridge={bridge}
          projectSlug={projectSlug}
          hostLabel={hostLabel}
          onClose={() => setViewing(false)}
          // The viewer's stop may have changed what the host holds.
          onStopped={() => void refresh()}
        />
      ) : null}
    </section>
  );
}
