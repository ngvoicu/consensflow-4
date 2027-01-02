import { type CSSProperties, Fragment, type ReactNode } from "react";
import type { BoardView } from "../../bindings/BoardView";
import type { ProjectView } from "../../bindings/ProjectView";
import type { Bridge } from "../../host/bridge";
import { ChiefColumn } from "../ChiefColumn";
import { CounselColumn } from "../CounselColumn";
import { foldsTo, type ResolvedColumn } from "../layout";
import type { RecoveryHandlers } from "../RecoveryActions";
import { TerminalsColumn } from "../TerminalsColumn";
import type { Host } from "./useHost";
import type { Workspace } from "./useWorkspace";

/**
 * The resizable, collapsible columns: Counsel, the Chief, `boardColumn` and the terminals, with
 * what floats over them (`children`). Columns collapse via CSS `display: none` so mounted
 * terminals never unmount or replay (`#17`).
 */
export function WorkspaceColumns({
  bridge,
  host,
  projects,
  board,
  workspace,
  recoveryActions,
  boardColumn,
  children,
}: {
  bridge: Bridge;
  host: Host;
  projects: readonly ProjectView[] | null;
  board: BoardView | null;
  workspace: Workspace;
  /** What a member's way out of a limit does here. */
  recoveryActions: RecoveryHandlers;
  boardColumn: ReactNode;
  children: ReactNode;
}) {
  const { layout, terminalsCol, chief, counsels, lit, setLit } = workspace;
  const { resolved } = layout;
  // What each column of terminals is told alike.
  const terminals = {
    bridge,
    since: host.latched.since,
    hostId: host.latched.hostId,
    bootId: host.latched.bootId,
    isRemote: host.isRemote,
    reveal: workspace.reveal,
    onChanged: recoveryActions.onChanged,
    recovery: board ? { board, actions: recoveryActions } : undefined,
  };

  const column = (col: ResolvedColumn): ReactNode => {
    if (col.id === "board") {
      return boardColumn;
    }
    if (!board) {
      return null;
    }
    const of = {
      ...terminals,
      project: board.project.slug,
      projects: projects ?? undefined,
      paused: board.project.paused,
      closed: board.project.closed,
      archived: Boolean(board.project.archived),
      counsels,
      collapsed: col.collapsed,
      autoRailed: col.autoRailed,
      onToggle: () => layout.toggleWorkspaceColumn(col),
    };
    const key = `${host.sessionScope}:${board.project.slug}:${col.id}`;
    if (col.id === "counsel") {
      return (
        <CounselColumn
          key={key}
          {...of}
          consensus={board.consensus}
          lit={lit}
          onFocusColumn={() => layout.setFocusedColumn("counsel")}
          onLit={setLit}
        />
      );
    }
    if (col.id === "chief") {
      return (
        <ChiefColumn
          key={key}
          {...of}
          chief={chief}
          lit={chief !== null && lit === chief.name}
          foldsTo={foldsTo(resolved, "chief")}
          onFocusColumn={() => layout.setFocusedColumn("chief")}
          onLit={() => chief && setLit(chief.name)}
        />
      );
    }
    return null;
  };

  return (
    <main
      className="main"
      ref={layout.main}
      data-resizing={layout.resizing ? "true" : undefined}
      style={{ gridTemplateColumns: layout.gridTemplateColumns } as CSSProperties}
    >
      {resolved.map((col, idx) => (
        <Fragment key={col.id}>
          {idx > 0 ? <ColumnDivider {...layout.dividerHandlers(idx)} /> : null}
          {column(col)}
        </Fragment>
      ))}
      {/* Mounted with no column of its own too: it hides itself while no worker is shown (`open`). */}
      {board ? (
        <TerminalsColumn
          key={`${host.sessionScope}:${board.project.slug}:terminals`}
          {...terminals}
          board={board}
          shown={workspace.shown}
          workers={workspace.workers}
          open={workspace.workers.length > 0}
          lit={lit}
          collapsed={terminalsCol?.collapsed ?? false}
          autoRailed={terminalsCol?.autoRailed ?? false}
          onToggle={() => terminalsCol && layout.toggleWorkspaceColumn(terminalsCol)}
          onFocusColumn={() => layout.setFocusedColumn("terminals")}
          onLit={setLit}
          onHide={workspace.hideTerminal}
        />
      ) : null}
      {children}
    </main>
  );
}

/** The splitter between two columns, by pointer or by the arrow keys. */
function ColumnDivider({ disabled, leftId, rightId, value, ...handlers }: ReturnType<Workspace["layout"]["dividerHandlers"]>) {
  return (
    <div
      className="col-divider"
      data-disabled={disabled ? "true" : undefined}
      role="separator"
      aria-orientation="vertical"
      aria-label={`Resize ${leftId ?? "left"} and ${rightId ?? "right"}`}
      aria-valuenow={disabled ? undefined : value.now}
      aria-valuemin={disabled ? undefined : value.min}
      aria-valuemax={disabled ? undefined : value.max}
      tabIndex={disabled ? -1 : 0}
      {...handlers}
    />
  );
}
