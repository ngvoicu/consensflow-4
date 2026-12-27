import { type CSSProperties, useEffect, useState } from "react";
import type { BoardView } from "../../bindings/BoardView";
import type { Bridge } from "../../host/bridge";
import { type BoardActions, BoardPage, BoardRailAttention, BoardRailLinks } from "../Board";
import { BoardRailReports } from "../Cooldowns";
import { foldsTo } from "../layout";
import { FoldButton, Problem } from "../parts";
import type { Host } from "./useHost";
import type { Workspace } from "./useWorkspace";

/** The Board's column: its head, its rail while folded, and the board of the project shown. */
export function BoardColumn({
  bridge,
  host,
  project,
  board,
  problem,
  workspace,
  actions,
}: {
  bridge: Bridge;
  host: Host;
  project: string | null;
  board: BoardView | null;
  problem: string | null;
  workspace: Workspace;
  actions: Omit<BoardActions, "shown" | "onShowTerminal" | "onHideTerminal" | "blockedOnly">;
}) {
  const { layout, boardCol, boardPeek, boardPeekAt } = workspace;
  // The Blocked filter, while anyone is blocked: it is of one project on one host.
  const [blockedFilter, setBlockedFilter] = useState<string | null>(null);
  const blockedCount = board?.members.filter((member) => member.availability.state === "blocked").length ?? 0;
  const filterScope = `${host.sessionScope}:${project}`;
  const blockedOnly = blockedCount > 0 && blockedFilter === filterScope;
  useEffect(() => {
    if (!blockedCount || blockedFilter !== filterScope) setBlockedFilter(null);
  }, [blockedCount, blockedFilter, filterScope]);

  return (
    <section
      className="workspace-col board-col"
      data-column="board"
      data-collapsed={boardCol?.collapsed ? "true" : undefined}
      data-autorailed={boardCol?.autoRailed ? "true" : undefined}
      data-peek={boardPeekAt?.side}
      style={boardPeekAt ? ({ "--peek-width": `${boardPeekAt.width}px` } as CSSProperties) : undefined}
      aria-label="Board"
      // The keyboard in a peeked Board, or back on its rail as the peek ends, chooses
      // no column: the others stay as wide as they are.
      onFocusCapture={() => {
        if (!boardPeek.open) layout.setFocusedColumn("board");
      }}
      {...boardPeek.rail}
    >
      <div className="panel-head col-head">
        <h2 className="col-title">Board</h2>
        {!boardCol?.collapsed && blockedCount > 0 ? (
          <button
            type="button"
            className="quiet-button blocked-filter"
            aria-pressed={blockedOnly}
            onClick={() => setBlockedFilter(blockedOnly ? null : filterScope)}
          >
            Blocked {blockedCount}
          </button>
        ) : null}
        {layout.present.length > 1 && boardCol ? (
          <FoldButton
            pressed={!boardCol.collapsed}
            what="Board"
            to={foldsTo(layout.resolved, "board")}
            onClick={() => layout.toggleWorkspaceColumn(boardCol)}
          />
        ) : null}
      </div>
      {boardCol?.collapsed ? (
        <button type="button" className="col-rail-label" onClick={() => layout.toggleWorkspaceColumn(boardCol)} title="Expand Board">
          Board
          {board && !problem ? (
            <>
              <BoardRailLinks members={board.members} />
              <BoardRailAttention members={board.members} />
              <BoardRailReports members={board.members} />
            </>
          ) : null}
        </button>
      ) : null}
      <div className="col-body board" tabIndex={0} role="region" aria-label="Task board">
        {problem ? (
          <Problem>{problem}</Problem>
        ) : board ? (
          <BoardPage
            bridge={bridge}
            board={board}
            sessionScope={host.sessionScope}
            actions={{
              ...actions,
              shown: workspace.shown,
              onShowTerminal: workspace.showTerminal,
              onHideTerminal: workspace.hideTerminal,
              blockedOnly,
            }}
          />
        ) : (
          <p className="board-empty">{project && host.connected ? "Loading board…" : ""}</p>
        )}
      </div>
    </section>
  );
}
