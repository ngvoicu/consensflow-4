import { useEffect, useRef } from "react";
import type { MemberView } from "../bindings/MemberView";
import type { Bridge } from "../host/bridge";
import { FoldButton } from "./parts";
import { TerminalCard } from "./TerminalCard";

/**
 * Permanent Chief of Staff terminal column.
 * Collapsed or auto-railed state hides `.col-body` with CSS `display: none` so the Chief's
 * mounted PTY pane never unmounts or replays (`#17`, `#30`).
 */
export function ChiefColumn({
  bridge,
  project,
  paused = false,
  chief,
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
  onOpenSettings,
  onChanged,
}: {
  bridge: Bridge;
  project: string;
  paused?: boolean | undefined;
  chief: MemberView | null;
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
  onOpenSettings?: (() => void) | undefined;
  onChanged: () => void;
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
            paused={paused}
            member={chief}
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
          />
        ) : (
          <div className="terminal-card terminal-off">
            <div className="terminal-off-what">No Chief of Staff yet.</div>
            <div className="terminal-off-why">Every project needs a Chief before it can resume.</div>
            {onOpenSettings ? (
              <button type="button" className="primary-button" onClick={onOpenSettings}>
                Hire Chief in Project settings
              </button>
            ) : null}
          </div>
        )}
      </div>
    </section>
  );
}
