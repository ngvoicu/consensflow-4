import type { Link } from "../../host/link";
import type { MachinesApi } from "../../host/machines";
import type { UpdatesApi } from "../../host/updates";
import { AddMachineDialog } from "../dialogs/AddMachineDialog";
import { MachineSettingsDialog } from "../dialogs/MachineSettingsDialog";
import { UpdatesDialog } from "../dialogs/UpdatesDialog";
import { AppSettingsDialog } from "../ProjectDialogs";
import type { QuotaStatusState } from "../useQuotaStatus";
import type { MachineSwitch } from "./machineSwitch";
import type { BrowserSignIn } from "./useBrowserSignIn";
import type { DesktopControl } from "./useDesktopControl";
import type { Host } from "./useHost";
import type { WindowDialog } from "./useOverlays";
import type { Updates } from "./useUpdates";

/** The dialog open on the host, its machine or the app itself: of no one project. */
export function HostDialog({
  dialog,
  link,
  host,
  machines,
  machineSwitch,
  updater,
  updates,
  browser,
  desktop,
  quota,
  hasActiveAgents,
  onOpen,
  onChanged,
  onSaid,
  onClose,
}: {
  dialog: WindowDialog;
  link: Link;
  host: Host;
  machines: MachinesApi | undefined;
  machineSwitch: MachineSwitch;
  updater: UpdatesApi | undefined;
  updates: Updates;
  browser: BrowserSignIn;
  desktop: DesktopControl;
  quota: QuotaStatusState;
  hasActiveAgents: boolean;
  onOpen: (dialog: WindowDialog) => void;
  onChanged: () => void;
  onSaid: (words: string) => void;
  onClose: () => void;
}) {
  switch (dialog.kind) {
    case "addMachine":
      return machines ? (
        <AddMachineDialog
          machines={machines}
          onAdded={(profile, switchNow) => {
            void host.refreshMachines().then(() => {
              if (switchNow) {
                void machineSwitch.select(profile.id);
              }
            });
          }}
          onClose={onClose}
        />
      ) : null;
    case "machineSettings":
      return machines ? (
        <MachineSettingsDialog
          bridge={link}
          machines={machines}
          activeMachineId={host.machineId}
          profile={host.profile}
          linkState={host.state}
          appVersion={host.machines.appVersion}
          hasActiveAgents={hasActiveAgents}
          onUpdated={(words, stagedOnly) => {
            onSaid(words);
            if (stagedOnly !== undefined) {
              host.setStagedUpdate(stagedOnly);
            }
            void host.refreshMachines();
            if (stagedOnly === false) {
              link.retryNow?.();
            }
          }}
          // The machine removed is the one the window is on: removing it leaves it, as a switch does.
          onRemove={(machineId) => machineSwitch.leave(() => machines.remove(machineId))}
          onPauseReconnect={() => link.pauseReconnect?.()}
          onResumeReconnect={() => link.resumeReconnect?.()}
          onClose={onClose}
        />
      ) : null;
    case "updates":
      return updater ? (
        <UpdatesDialog updates={updater} snapshot={updates.snapshot} link={link} onSnapshot={updates.setSnapshot} onClose={onClose} />
      ) : null;
    case "appSettings":
      return (
        <AppSettingsDialog
          // Another machine, or the same one connected to anew: its own settings, read afresh.
          key={host.connection}
          bridge={link}
          hostLabel={host.label}
          isRemote={host.isRemote}
          connected={host.connected}
          host={host.info}
          browserReach={browser.reach}
          browserAuth={browser.session}
          onBrowserAuth={browser.tell}
          quota={quota}
          initialQuotaScope={dialog.quotaScope}
          initialSection={dialog.section}
          onOpenMachineSettings={host.hasShell ? () => onOpen({ kind: "machineSettings" }) : undefined}
          onSaid={onSaid}
          // A save here may be of Computer Use: its control in the command bar goes by what the host answered, at once.
          onCapabilitiesView={(view) => desktop.setMode(view.settings.computerUse)}
          onClose={() => {
            onClose();
            onChanged();
          }}
        />
      );
    default:
      return null;
  }
}
