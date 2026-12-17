import { useEffect, useId, useState } from "react";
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
 * The shown project's CF4 browser, in a dialog over the window: the panel that signs it in,
 * under the project's name. The panel is there at once, whatever the host has yet to say of
 * its screen. The window keys it by machine, connection and project, so another of any of
 * them starts it afresh.
 */
export function BrowserAuthDialog({
  bridge,
  projectSlug,
  projectName,
  hostLabel,
  supported,
  canCapabilities,
  onSaid,
  onClose,
}: {
  bridge: Bridge;
  projectSlug: string;
  projectName: string;
  /** "Local", or the remote machine's name. */
  hostLabel: string;
  /** Whether the host knows the CF4 browser. */
  supported: boolean;
  /** Whether the host can say what it is: here, whether it has a screen. */
  canCapabilities: boolean;
  onSaid?: ((words: string) => void) | undefined;
  onClose: () => void;
}) {
  const titleId = useId();
  const isHeadless = useHeadless(bridge, supported && canCapabilities);
  return (
    <Dialog labelledBy={titleId} onClose={onClose}>
      <div className="browser-dialog">
        <header className="browser-dialog-head">
          <h2 id={titleId}>Browser of {projectName}</h2>
          <button type="button" className="quiet-button" onClick={onClose}>
            Close
          </button>
        </header>
        <BrowserAuthPanel bridge={bridge} projectSlug={projectSlug} hostLabel={hostLabel} isHeadless={isHeadless} supported={supported} onSaid={onSaid} />
      </div>
    </Dialog>
  );
}
