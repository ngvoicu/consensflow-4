import { useEffect, useId, useState } from "react";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { Bridge } from "../../host/bridge";
import { Dialog } from "../parts";
import { BrowserAuthPanel } from "./BrowserAuthPanel";
import "../../styles/capabilities.css";

/**
 * Whether the host has no screen of its own, in the host's own word for it: asked for once,
 * and `false` until the host has said so, as on a host that cannot say or does not answer.
 */
function useHeadless(bridge: Bridge, canSay: boolean): boolean {
  const [headless, setHeadless] = useState(false);
  useEffect(() => {
    if (!canSay) {
      return;
    }
    let shown = true;
    bridge.request({ op: "hostCapabilitiesGet" }).then(
      (answer) => {
        if (shown && answer.kind === "hostCapabilities") {
          setHeadless(answer.view.isHeadless);
        }
      },
      () => undefined,
    );
    return () => {
      shown = false;
    };
  }, [bridge, canSay]);
  return headless;
}

/**
 * This host's shared CF4 browser, in a dialog over the window, or over Settings. The panel is
 * there at once, whatever the host has yet to say of its screen. The window keys it by machine
 * and connection, so another host or a fresh connection starts it afresh.
 */
export function BrowserAuthDialog({
  bridge,
  hostLabel,
  supported,
  canCapabilities = false,
  isHeadless,
  reach,
  session,
  onSession,
  initialUrl,
  autoOpen,
  onSaid,
  onClose,
}: {
  bridge: Bridge;
  /** "Local", or the remote machine's name. */
  hostLabel: string;
  /** Whether the host knows the CF4 browser. */
  supported: boolean;
  /** Whether the host can say what it is: here, whether it has a screen. */
  canCapabilities?: boolean | undefined;
  /** Whether the host has no screen, where whoever draws this has been told: the host is then not asked. */
  isHeadless?: boolean | undefined;
  /** The host reach this dialog belongs to (`null` while disconnected); omitted when mounted standalone. */
  reach?: number | null | undefined;
  /** Latest host-level session snapshot for `reach`, when managed by the window. */
  session?: BrowserAuthSessionView | null | undefined;
  /** Reports accepted session snapshots back to the window for `reach`. */
  onSession?: ((reach: number, session: BrowserAuthSessionView) => void) | undefined;
  /** The page an agent asked for a sign-in on, and whether the browser is opened there at once. */
  initialUrl?: string | undefined;
  autoOpen?: boolean | undefined;
  onSaid?: ((words: string) => void) | undefined;
  onClose: () => void;
}) {
  const titleId = useId();
  const asked = useHeadless(bridge, supported && canCapabilities && isHeadless === undefined);
  return (
    <Dialog labelledBy={titleId} onClose={onClose}>
      <div className="browser-dialog">
        <header className="browser-dialog-head">
          <h2 id={titleId}>CF4 browser</h2>
          <button type="button" className="quiet-button" onClick={onClose}>
            Close
          </button>
        </header>
        <BrowserAuthPanel
          bridge={bridge}
          hostLabel={hostLabel}
          isHeadless={isHeadless ?? asked}
          supported={supported}
          reach={reach}
          session={session}
          onSession={onSession}
          initialUrl={initialUrl}
          autoOpen={autoOpen}
          onSaid={onSaid}
        />
      </div>
    </Dialog>
  );
}
