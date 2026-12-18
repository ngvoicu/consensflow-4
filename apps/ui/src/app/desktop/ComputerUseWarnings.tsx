import type { ComputerUseWarning } from "./useComputerUse";
import "../../styles/desktop.css";

/**
 * What is out of the ordinary about Computer Use, in lines under the command bar: a cleanup that
 * failed, a connection lost while it was on, a desktop another host holds, an Enable or a Stop
 * that did not go through, and a machine that was left with it on. Each names the machine it is
 * of. One that is the person's to put away has a Dismiss; one that says how things still stand
 * goes when they no longer do.
 *
 * Draws nothing while there is nothing to warn of: Computer Use off, on, recovering supervision,
 * or in use takes no room under the bar.
 */
export function ComputerUseWarnings({ warnings }: { warnings: readonly ComputerUseWarning[] }) {
  if (warnings.length === 0) {
    return null;
  }
  return (
    <section className="computer-use-warnings" aria-label="Computer Use warnings">
      {warnings.map((one) => (
        <p key={one.id} className="computer-use-warning" data-tone={one.tone} role="alert">
          <span>
            <strong>{one.lead}</strong> {one.words}
          </span>
          {one.onDismiss ? (
            <button type="button" className="quiet-button" onClick={one.onDismiss}>
              Dismiss
            </button>
          ) : null}
        </p>
      ))}
    </section>
  );
}
