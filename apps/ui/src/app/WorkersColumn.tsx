import { useEffect, useRef } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { Bridge } from "../host/bridge";
import { holdsTask } from "./lanes";
import { FoldButton } from "./parts";
import { cardsOf, TerminalCard } from "./TerminalCard";

/**
 * Far-right dynamic Worker terminals column, present whenever the person has revealed one or
 * more taking members (`shownWorkers.length > 0`).
 *
 * Revealing a worker terminal brings its card into view WITHOUT moving keyboard focus (`#31`)
 * so accidental keystrokes never hold board delivery; clicking inside enables immediate typing.
 * Collapsed or auto-railed state hides `.col-body` with CSS `display: none` so mounted worker
 * PTY panes never unmount (`#17`, `#30`).
 */
export function WorkersColumn({
  bridge,
  board,
  workers,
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
}: {
  bridge: Bridge;
  board: BoardView;
  workers: MemberView[];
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
}) {
  const stackRef = useRef<HTMLDivElement>(null);
  const cards = cardsOf(workers);

  // Scroll revealed worker card into view WITHOUT stealing keyboard focus (`#31`).
  useEffect(() => {
    if (!reveal || collapsed) return;
    if (!workers.some((w) => w.name === reveal.member)) return;
    const frame = requestAnimationFrame(() => {
      const sel = `.terminal-card[data-member="${CSS.escape(reveal.member)}"]${reveal.task !== null ? `[data-task="${CSS.escape(reveal.task)}"]` : ""}`;
      const card =
        stackRef.current?.querySelector<HTMLElement>(sel) ??
        stackRef.current?.querySelector<HTMLElement>(`.terminal-card[data-member="${CSS.escape(reveal.member)}"]`);
      card?.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
    });
    return () => cancelAnimationFrame(frame);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reveal?.n, collapsed]);

  return (
    <aside
      className="workspace-col workers-col"
      data-column="workers"
      data-collapsed={collapsed ? "true" : undefined}
      data-autorailed={autoRailed ? "true" : undefined}
      aria-label="Worker terminals"
      onFocusCapture={onFocusColumn}
    >
      <div className="panel-head col-head">
        <h2 className="col-title">
          Workers ({cards.length})
        </h2>
        <FoldButton pressed={!collapsed} what="workers" to="right" onClick={onToggle} />
      </div>
      {collapsed ? (
        <button type="button" className="col-rail-label" onClick={onToggle} title="Expand Workers">
          Workers ({cards.length})
        </button>
      ) : null}
      <div className="col-body workers-stack" ref={stackRef}>
        {cards.map(({ key, member, terminal }) => (
          <TerminalCard
            key={key}
            bridge={bridge}
            project={board.project.slug}
            paused={board.project.paused}
            member={member}
            terminal={terminal}
            inHand={terminal !== null || holdsTask(board, member)}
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
          />
        ))}
      </div>
    </aside>
  );
}
