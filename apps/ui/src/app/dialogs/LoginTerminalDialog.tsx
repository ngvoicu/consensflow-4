import { useEffect, useRef, useState } from "react";
import type { Bridge } from "../../host/bridge";
import { TerminalPane } from "../../terminal/TerminalPane";
import { Dialog } from "../parts";
import { harnessName } from "../words";

/**
 * Private ephemeral login terminal spawned directly on the target host (`HostRequest::LoginPaneSpawn`)
 * so the user can authenticate a remote harness without ConsensFlow ever reading, copying, or
 * recording credentials in ledger history or logs (`RM-08`).
 */
export function LoginTerminalDialog({
  bridge,
  harnessId,
  hostLabel,
  isRemote,
  onDone,
  onClose,
}: {
  bridge: Bridge;
  harnessId: string;
  hostLabel?: string | undefined;
  isRemote?: boolean | undefined;
  onDone?: (() => void) | undefined;
  onClose: () => void;
}) {
  const [paneId, setPaneId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [exitCode, setExitCode] = useState<number | null>(null);
  const paneRef = useRef<string | null>(null);

  useEffect(() => {
    let active = true;
    void (async () => {
      try {
        const res = await bridge.request({ op: "loginPaneSpawn", harness: harnessId, cols: 120, rows: 36 });
        if (!active) {
          if (res.kind === "paneSpawned") {
            void bridge.request({ op: "paneKill", pane_id: res.pane_id }).catch(() => undefined);
          }
          return;
        }
        if (res.kind !== "paneSpawned") {
          setError(res.kind === "error" ? res.message : `could not open login terminal (${res.kind})`);
          return;
        }
        paneRef.current = res.pane_id;
        setPaneId(res.pane_id);
      } catch (err) {
        if (active) {
          setError(err instanceof Error ? err.message : String(err));
        }
      }
    })();
    return () => {
      active = false;
      const spawned = paneRef.current;
      paneRef.current = null;
      if (spawned) {
        void bridge.request({ op: "paneKill", pane_id: spawned }).catch(() => undefined);
      }
    };
  }, [bridge, harnessId]);

  const finish = () => {
    onDone?.();
    onClose();
  };

  return (
    <Dialog kind="terminal" labelledBy="login-terminal-title" onClose={finish}>
      <div className="dialog-form login-terminal-dialog">
        <div className="login-terminal-head">
          <h2 id="login-terminal-title">
            Sign in to {harnessName(harnessId)}
            {hostLabel ? ` on ${hostLabel}` : ""}
          </h2>
          <button type="button" className="slot-panel-close" aria-label="Close sign-in terminal" title="Close" onClick={finish}>
            ×
          </button>
        </div>
        <p className="dialog-help">
          This private terminal runs directly on {hostLabel ?? "this host"} and is never stored in ConsensFlow history or logs.
        </p>
        {error ? <p className="refusal" role="alert">{error}</p> : null}
        {paneId ? (
          <div className="login-terminal-box">
            <TerminalPane
              bridge={bridge}
              paneId={paneId}
              harness={harnessId}
              since={1}
              isRemote={isRemote}
              onExited={(code) => setExitCode(code)}
            />
          </div>
        ) : !error ? (
          <p className="dialog-help">Starting login terminal…</p>
        ) : null}
        {exitCode !== null ? (
          <p className="dialog-help" role="status">
            {exitCode === 0 ? "Login process finished." : `Login process exited with status ${exitCode}.`}
          </p>
        ) : null}
        <div className="dialog-actions">
          <button type="button" className="primary-button" onClick={finish}>
            Done
          </button>
        </div>
      </div>
    </Dialog>
  );
}
