import { flushSync } from "react-dom";
import type { Link } from "../../host/link";
import type { MachinesApi, MachinesState } from "../../host/machines";
import { errorText } from "../../host/updates";
import type { DesktopControl } from "./useDesktopControl";
import type { Host } from "./useHost";

export type MachineSwitch = ReturnType<typeof machineSwitch>;

/** Going from the machine the window is on to another. `onLeft` drops what the window kept of the one it left. */
export function machineSwitch({
  link,
  machines,
  host,
  desktop,
  onLeft,
  onSaid,
}: {
  link: Link;
  machines: MachinesApi | undefined;
  host: Host;
  desktop: DesktopControl;
  onLeft: () => void;
  onSaid: (words: string) => void;
}) {
  /**
   * Leaves the machine the window is on, by `by`: a switch to another, or its own removal.
   * Rejects, with the window still on the machine, where `by` does.
   *
   * Desktop control live on the machine is stopped first, while the link still leads to it. One
   * Stop, pinned to that host and boot and to the connection being left, and never sent again, so
   * nothing of it can land on the machine the window comes to. From before the Stop goes out the
   * machine's supervision is not renewed: a Stop not answered yet is never outlasted by a Renew
   * sent after it.
   */
  const leave = async (by: () => Promise<MachinesState>) => {
    // Drawn before anything is sent, wherever this is called from: the renewing of Computer Use ends with it.
    flushSync(() => host.setLeaving(true));
    try {
      const departure = await desktop.depart();
      const next = await by();
      // Nothing that was the machine's is kept to act on where the window now is.
      desktop.departed(departure);
      onLeft();
      host.setMachines(next);
      link.retryNow?.();
    } finally {
      host.setLeaving(false);
    }
  };

  const select = async (machineId: string) => {
    if (!machines) return;
    try {
      await leave(() => machines.select(machineId));
    } catch (error) {
      onSaid(errorText(error));
    }
  };

  return { leave, select };
}
