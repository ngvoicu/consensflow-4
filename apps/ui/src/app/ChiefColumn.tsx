import { useEffect, useRef } from "react";
import type { MemberView } from "../bindings/MemberView";
import type { ProjectView } from "../bindings/ProjectView";
import type { Bridge } from "../host/bridge";
import { FoldButton } from "./parts";
import type { RecoveryContext } from "./RecoveryActions";
import { TerminalCard } from "./TerminalCard";

/**
 * Permanent Chief of Staff terminal column.
 * Collapsed or auto-railed state hides `.col-body` with CSS `display: none` so the Chief's
 * mounted PTY pane never unmounts or replays (`#17`, `#30`).
 */
export function ChiefColumn({
  bridge,
  project,
  projects,
  paused = false,
  closed = false,
  archived = false,
  chief,
  counsels,
  since,
  hostId,
  bootId,
  isRemote,
  lit,
  collapsed,
  autoRailed,
  foldsTo,
  reveal,
  onToggle,
  onFocusColumn,
  onLit,
  onChanged,
  recovery,
}: {
  bridge: Bridge;
  project: string;
  projects?: readonly ProjectView[] | undefined;
  paused?: boolean | undefined;
  closed?: boolean | undefined;
  /** Archived, and so paused: its terminals say to restore it first. */
  archived?: boolean | undefined;
  chief: MemberView | null;
  counsels?: MemberView[] | undefined;
  since: number;
  hostId?: string | undefined;
  bootId?: string | undefined;
  isRemote?: boolean | undefined;
  lit: boolean;
  collapsed: boolean;
  autoRailed: boolean;
  /** The side its rail sits on, by the columns open beside it (`foldsTo` of the layout). */
  foldsTo: "left" | "right";
  reveal: { member: string; task: string | null; n: number } | null;
  onToggle: () => void;
  onFocusColumn: () => void;
  onLit: () => void;
  onChanged: () => void;
  recovery?: RecoveryContext | undefined;
}) {
  const bodyRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!chief || !reveal || collapsed || reveal.member !== chief.name) return;
    const frame = requestAnimationFrame(() => {
      bodyRef.current?.querySelector<HTMLElement>(".xterm-helper-textarea")?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reveal?.n, collapsed, chief?.name]);

  return (
    <section
      className="workspace-col chief-col"
      data-column="chief"
      data-collapsed={collapsed ? "true" : undefined}
      data-autorailed={autoRailed ? "true" : undefined}
      aria-label="Chief terminal"
      onFocusCapture={onFocusColumn}
    >
      <div className="panel-head col-head">
        <h2 className="col-title">Chief</h2>
        <FoldButton pressed={!collapsed} what="Chief" to={foldsTo} onClick={onToggle} />
      </div>
      {collapsed ? (
        <button type="button" className="col-rail-label" onClick={onToggle} title="Expand Chief">
          Chief
        </button>
      ) : null}
      <div className="col-body chief-body" ref={bodyRef}>
        {chief ? (
          <TerminalCard
            bridge={bridge}
            project={project}
            projects={projects}
            paused={paused}
            closed={closed}
            archived={archived}
            member={chief}
            counsels={counsels}
            since={since}
            hostId={hostId}
            bootId={bootId}
            isRemote={isRemote}
            lit={lit}
            onKeys={() => {
              onFocusColumn();
              onLit();
            }}
            onChanged={onChanged}
            recovery={recovery}
          />
        ) : null}
      </div>
    </section>
  );
}
