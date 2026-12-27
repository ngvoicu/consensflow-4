import type { BoardView } from "../../bindings/BoardView";
import type { ProjectView } from "../../bindings/ProjectView";
import { ComputerUseControl } from "../desktop";
import { waitingForYou } from "../lanes";
import { MachineSwitcher } from "../MachineSwitcher";
import { Icon, ICONS } from "../parts";
import { parentPeersInFolder, projectsNamed, projectTitle } from "../projectForms";
import type { DesktopControl } from "./useDesktopControl";
import type { Host } from "./useHost";
import type { WindowDialog } from "./useOverlays";
import type { Updates } from "./useUpdates";

/** The command bar: the machine the window is on, the project shown, and the way to each dialog. */
export function TopBar({
  host,
  computerUse,
  updates,
  projects,
  project,
  board,
  note,
  onSelectMachine,
  onInbox,
  onOpen,
}: {
  host: Host;
  computerUse: DesktopControl["computerUse"];
  /** The app's updater, where there is one. */
  updates: Updates | null;
  projects: readonly ProjectView[] | null;
  project: string | null;
  board: BoardView | null;
  note: string | undefined;
  onSelectMachine: (machineId: string) => void;
  onInbox: () => void;
  onOpen: (dialog: WindowDialog) => void;
}) {
  const waiting = board ? waitingForYou(board).inboxCount : 0;
  return (
    <header className="command-bar">
      <Brand />
      {host.hasShell ? (
        <MachineSwitcher
          activeMachineId={host.machineId}
          machines={host.machines.machines}
          linkState={host.state}
          appVersion={host.machines.appVersion}
          stagedUpdate={host.stagedUpdate}
          switching={host.leaving}
          onSelect={onSelectMachine}
          onAddMachine={() => onOpen({ kind: "addMachine" })}
          onOpenSettings={() => onOpen({ kind: "machineSettings" })}
          {...(updates ? { onOpenUpdates: () => onOpen({ kind: "updates" }), updateBadge: updates.badge } : {})}
        />
      ) : null}
      <ComputerUseControl use={computerUse} isRemote={host.isRemote} />
      <CurrentProject projects={projects ?? []} current={projects?.find((one) => one.slug === project)} />
      {note ? <span className="bar-note">{note}</span> : null}
      <span className="spacer" />
      <button type="button" className="quiet-button" data-waiting={waiting > 0 ? "true" : undefined} disabled={!board} onClick={onInbox}>
        Inbox{waiting > 0 ? ` (${waiting})` : ""}
      </button>
      <button type="button" className="quiet-button" disabled={!board} onClick={() => onOpen({ kind: "teamInbox" })}>
        Team inbox
      </button>
      <button type="button" className="quiet-button" disabled={!board} onClick={() => onOpen({ kind: "specs" })}>
        Project specs
      </button>
      <button type="button" className="quiet-button" disabled={!board} onClick={() => onOpen({ kind: "memory" })}>
        Project memory
      </button>
      {host.can.routines ? (
        <RoutinesButton attention={board?.routinesAttention ?? 0} disabled={!board} onClick={() => onOpen({ kind: "routines" })} />
      ) : null}
      <button
        type="button"
        className="quiet-button"
        disabled={!board}
        onClick={() => board && onOpen({ kind: "settings", slug: board.project.slug, fromMenu: false })}
      >
        Project settings
      </button>
      <button type="button" className="primary-button" disabled={!host.connected} onClick={() => onOpen({ kind: "newProject" })}>
        New project
      </button>
      {/* The host's own settings: there with no project open, as long as a host is reached. */}
      <button
        type="button"
        className="icon-button bar-gear"
        aria-label="Settings"
        title="Settings"
        disabled={!host.connected}
        onClick={() => onOpen({ kind: "appSettings", section: "rules" })}
      >
        <Icon paths={ICONS.gear} />
      </button>
    </header>
  );
}

/** The project shown, by name and folder, and whether other projects share that folder. */
function CurrentProject({ projects, current }: { projects: readonly ProjectView[]; current: ProjectView | undefined }) {
  const title = current ? projectTitle(projects, current) : "No project";
  const peers = current ? parentPeersInFolder(projects, current) : [];
  return (
    <div className="session-id">
      {/* In full on hover: the name is cut short where the bar has no room for it. */}
      <h1 title={current ? title : undefined}>{title}</h1>
      {current?.archived ? <span className="project-state">archived</span> : null}
      {current && peers.length > 0 ? (
        <span className="project-shared" title={`Shares this folder with ${projectsNamed(peers)}: files and Git are shared, each board is its own`}>
          {current.slug} · shared folder
        </span>
      ) : null}
      <span className="project-directory">{current?.dir}</span>
    </div>
  );
}

function RoutinesButton({ attention, disabled, onClick }: { attention: number; disabled: boolean; onClick: () => void }) {
  return (
    <button
      type="button"
      className="quiet-button bar-routines"
      data-waiting={attention > 0 ? "true" : undefined}
      aria-label={attention > 0 ? `Routines, ${attention} to look at` : "Routines"}
      title={attention > 0 ? `${attention} ${attention === 1 ? "routine needs" : "routines need"} attention` : "Routines"}
      disabled={disabled}
      onClick={onClick}
    >
      <Icon paths={ICONS.routine} />
      <span className="bar-routines-name">Routines</span>
      {attention > 0 ? <span>({attention})</span> : null}
    </button>
  );
}

function Brand() {
  return (
    <span className="brand">
      <svg className="brand-mark" viewBox="0 0 32 32" width="18" height="18" aria-hidden="true">
        <defs>
          <linearGradient id="cf4BrandL" x1="2" y1="16" x2="15" y2="16" gradientUnits="userSpaceOnUse">
            <stop offset="0%" stopColor="#6EE7C8" />
            <stop offset="100%" stopColor="#0F766E" />
          </linearGradient>
          <linearGradient id="cf4BrandR" x1="17" y1="16" x2="30" y2="16" gradientUnits="userSpaceOnUse">
            <stop offset="0%" stopColor="#38BDF8" />
            <stop offset="100%" stopColor="#6366F1" />
          </linearGradient>
        </defs>
        <g fill="url(#cf4BrandL)">
          <path d="M5 7C9 8 11 13 15 15.2V16C11 14 8 10 3.5 9.5Z" />
          <path d="M2.6 12C7.5 12.2 10.5 14.5 15 15.6V16.4C10.5 15.5 7.5 14.4 2.2 14.8Z" />
          <path d="M2.2 17.2C7.5 17.6 10.5 16.5 15 15.6V16.4C10.5 17.5 7.5 19.8 2.6 20Z" />
          <path d="M3.5 22.5C8 22 11 18 15 16V16.8C11 19 9 24 5 25Z" />
        </g>
        <g fill="url(#cf4BrandR)">
          <path d="M27 7C23 8 21 13 17 15.2V16C21 14 24 10 28.5 9.5Z" />
          <path d="M29.4 12C24.5 12.2 21.5 14.5 17 15.6V16.4C21.5 15.5 24.5 14.4 29.8 14.8Z" />
          <path d="M29.8 17.2C24.5 17.6 21.5 16.5 17 15.6V16.4C21.5 17.5 24.5 19.8 29.4 20Z" />
          <path d="M28.5 22.5C24 22 21 18 17 16V16.8C21 19 23 24 27 25Z" />
        </g>
        <circle cx="16" cy="16" r="2.7" fill="#FFFFFF" />
      </svg>
      <span className="brand-name">ConsensFlow</span>
    </span>
  );
}
