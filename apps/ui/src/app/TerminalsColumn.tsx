import { useEffect, useRef } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { Bridge } from "../host/bridge";
import { FoldButton } from "./parts";
import type { RecoveryContext } from "./RecoveryActions";
import { cardsOf, TerminalCard } from "./TerminalCard";

/**
 * Far-right Terminals column for revealed task-taking workers.
 */
export function TerminalsColumn({
  bridge,
  board,
  shown,
  workers,
  open = true,
  since,
  hostId,
  bootId,
  isRemote,
  lit,
  collapsed,
  autoRailed,
  reveal,
  onToggle,
  onFocusColumn,
  onLit,
  onHide,
  onChanged,
  recovery,
}: {
  bridge: Bridge;
  board: BoardView;
  /** Member names explicitly revealed via the eye icon. */
  shown: readonly string[];
  /** Revealed taking-role members. */
  workers: MemberView[];
  /** False while no worker is revealed: hides the entire column. */
  open?: boolean;
  since: number;
  hostId?: string | undefined;
  bootId?: string | undefined;
  isRemote?: boolean | undefined;
  lit: string | null;
  collapsed: boolean;
  autoRailed: boolean;
  reveal: { member: string; task: string | null; n: number } | null;
  onToggle: () => void;
  onFocusColumn: () => void;
  onLit: (key: string) => void;
  onHide: (member: string) => void;
  onChanged: () => void;
  recovery?: RecoveryContext | undefined;
}) {
  const stackRef = useRef<HTMLDivElement>(null);
  const counsels = board.members.filter((m) => m.role === "counsel");
  const workerCards = cardsOf(workers);
  const visibleCount = workerCards.length;

  // Scroll revealed card into view without stealing keyboard focus (`#31`).
  useEffect(() => {
    if (!open || !reveal || collapsed) return;
    if (!shown.includes(reveal.member)) return;
    const frame = requestAnimationFrame(() => {
      const sel = `.terminal-card[data-member="${CSS.escape(reveal.member)}"]${reveal.task !== null ? `[data-task="${CSS.escape(reveal.task)}"]` : ""}`;
      const card =
        stackRef.current?.querySelector<HTMLElement>(sel) ??
        stackRef.current?.querySelector<HTMLElement>(`.terminal-card[data-member="${CSS.escape(reveal.member)}"]`);
      const still = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;
      card?.scrollIntoView?.({ block: "nearest", behavior: still ? "auto" : "smooth" });
    });
    return () => cancelAnimationFrame(frame);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reveal?.n, collapsed, open]);

  return (
    <aside
      className="workspace-col terminals-col"
      data-column="terminals"
      data-collapsed={collapsed ? "true" : undefined}
      data-autorailed={autoRailed ? "true" : undefined}
      hidden={!open}
      aria-label="Terminals"
      onFocusCapture={onFocusColumn}
    >
      <div className="panel-head col-head">
        <h2 className="col-title">Terminals ({visibleCount})</h2>
        <FoldButton pressed={!collapsed} what="Terminals" to="right" onClick={onToggle} />
      </div>
      {collapsed ? (
        <button type="button" className="col-rail-label" onClick={onToggle} title="Expand Terminals">
          Terminals ({visibleCount})
        </button>
      ) : null}
      <div className="col-body terminals-stack" ref={stackRef}>
        {workerCards.map(({ key, member, terminal }) => (
          <TerminalCard
            key={key}
            bridge={bridge}
            project={board.project.slug}
            paused={board.project.paused}
            closed={board.project.closed}
            archived={Boolean(board.project.archived)}
            member={member}
            counsels={counsels}
            terminal={terminal}
            since={since}
            hostId={hostId}
            bootId={bootId}
            isRemote={isRemote}
            lit={lit === key}
            onKeys={() => {
              onFocusColumn();
              onLit(key);
            }}
            onHide={() => onHide(member.name)}
            onChanged={onChanged}
            recovery={recovery}
          />
        ))}
      </div>
    </aside>
  );
}
