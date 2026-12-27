import { useEffect, useId, useState } from "react";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { Bridge } from "../../host/bridge";
import { Dialog } from "../parts";
import { BrowserAuthPanel } from "./BrowserAuthPanel";
import "../../styles/capabilities.css";

/**
 * Whether the host has no screen of its own, in the host's own word for it: asked for once,
 * and `false` until the host has said so, as on one that does not answer. `known`: whoever draws
 * this was told already, and the host is not asked.
 */
function useHeadless(bridge: Bridge, known: boolean | undefined): boolean {
  const [headless, setHeadless] = useState(false);
  useEffect(() => {
    if (known !== undefined) {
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
  }, [bridge, known]);
  return known ?? headless;
}

/**
 * This host's shared CF4 browser, in a dialog over Settings. The panel is there at once, whatever
 * the host has yet to say of its screen.
 */
export function BrowserAuthDialog({
  bridge,
  hostLabel,
  isHeadless,
  reach,
  session,
  onSession,
  onSaid,
  onClose,
}: {
  bridge: Bridge;
  /** "Local", or the remote machine's name. */
  hostLabel: string;
  /** Whether the host has no screen, where whoever draws this has been told: the host is then not asked. */
  isHeadless?: boolean | undefined;
  /** The host reach this dialog belongs to (`null` while disconnected); omitted when mounted standalone. */
  reach?: number | null | undefined;
  /** Latest host-level session snapshot for `reach`, when managed by the window. */
  session?: BrowserAuthSessionView | null | undefined;
  /** Reports accepted session snapshots back to the window for `reach`. */
  onSession?: ((reach: number, session: BrowserAuthSessionView) => void) | undefined;
  onSaid?: ((words: string) => void) | undefined;
  onClose: () => void;
}) {
  const titleId = useId();
  const headless = useHeadless(bridge, isHeadless);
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
          isHeadless={headless}
          reach={reach}
          session={session}
          onSession={onSession}
          onSaid={onSaid}
        />
      </div>
    </Dialog>
  );
}
