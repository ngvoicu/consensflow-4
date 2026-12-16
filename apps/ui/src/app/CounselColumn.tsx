import { type CSSProperties, Fragment, type KeyboardEvent, type PointerEvent, useEffect, useRef, useState } from "react";
import type { MemberView } from "../bindings/MemberView";
import type { Bridge } from "../host/bridge";
import { COUNSEL_DIVIDER, dragCounselSplit, keep, keepCounselSplits, kept, keptCounselSplits } from "./layout";
import { FoldButton } from "./parts";
import { TerminalCard } from "./TerminalCard";

const foldedKey = (project: string) => `counsel.folded.${project}`;

function readFoldedPanes(project: string): Set<string> {
  const raw = kept(foldedKey(project));
  if (!raw) return new Set();
  try {
    const parsed: unknown = JSON.parse(raw);
    if (Array.isArray(parsed)) {
      return new Set(parsed.filter((item): item is string => typeof item === "string"));
    }
  } catch {
    // Ignore corrupt storage values.
  }
  return new Set();
}

/**
 * Optional far-left stacked Counsel column (1..2
 * independent private advisors; project stays read-only) with a vertical resize divider and
 * per-pane collapse. Collapsing hides `.col-body` via CSS `display: none` so mounted Counsel PTY
 * panes never unmount or replay (`#17`, `#30`, `CCB-20`).
 */
export function CounselColumn({
  bridge,
  project,
  paused = false,
  archived = false,
  counsels,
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
  onChanged,
}: {
  bridge: Bridge;
  project: string;
  paused?: boolean | undefined;
  /** Archived, and so paused: its terminals say to restore it first. */
  archived?: boolean | undefined;
  counsels: MemberView[];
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
  onChanged: () => void;
}) {
  const stackRef = useRef<HTMLDivElement>(null);
  const [splits, setSplits] = useState<number[]>(() => keptCounselSplits(project, counsels.length));
  const [foldedPanes, setFoldedPanes] = useState<Set<string>>(() => readFoldedPanes(project));
  const dragRef = useRef<{ index: number; startY: number; startSplits: number[] } | null>(null);
  const [dragging, setDragging] = useState(false);

  useEffect(() => {
    setSplits(keptCounselSplits(project, counsels.length));
  }, [project, counsels.length]);

  useEffect(() => {
    setFoldedPanes(readFoldedPanes(project));
  }, [project]);

  const togglePane = (name: string) => {
    setFoldedPanes((was) => {
      const next = new Set(was);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      keep(foldedKey(project), JSON.stringify([...next]));
      return next;
    });
  };

  useEffect(() => {
    if (!reveal || collapsed) return;
    if (!counsels.some((c) => c.name === reveal.member)) return;
    setFoldedPanes((was) => {
      if (!was.has(reveal.member)) return was;
      const next = new Set(was);
      next.delete(reveal.member);
      keep(foldedKey(project), JSON.stringify([...next]));
      return next;
    });
    const frame = requestAnimationFrame(() => {
      const card = stackRef.current?.querySelector<HTMLElement>(`.terminal-card[data-member="${CSS.escape(reveal.member)}"]`);
      card?.querySelector<HTMLElement>(".xterm-helper-textarea")?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reveal?.n, collapsed]);

  const effectiveSplits = splits.length === counsels.length ? splits : keptCounselSplits(project, counsels.length);
  const openCount = counsels.reduce((count, c) => count + (foldedPanes.has(c.name) ? 0 : 1), 0);
  const allCollapsed = counsels.length > 0 && openCount === 0;
  const openSplitSum = counsels.reduce(
    (sum, c, idx) => sum + (foldedPanes.has(c.name) ? 0 : (effectiveSplits[idx] ?? 1 / counsels.length)),
    0,
  );
  const rowTracks: string[] = [];
  counsels.forEach((counsel, idx) => {
    const isFolded = foldedPanes.has(counsel.name);
    if (isFolded) {
      rowTracks.push("max-content");
    } else {
      const weight =
        openSplitSum > 0
          ? ((effectiveSplits[idx] ?? 1 / counsels.length) / openSplitSum) * 100
          : 100 / Math.max(1, openCount);
      rowTracks.push(`minmax(0, ${weight.toFixed(4)}fr)`);
    }
    if (idx < counsels.length - 1) {
      const next = counsels[idx + 1];
      const bothOpen = !isFolded && next !== undefined && !foldedPanes.has(next.name);
      rowTracks.push(bothOpen ? `${COUNSEL_DIVIDER}px` : "6px");
    }
  });
  const rowsTemplate = rowTracks.join(" ");

  const startDrag = (index: number) => ({
    onPointerDown: (event: PointerEvent<HTMLDivElement>) => {
      event.preventDefault();
      try {
        event.currentTarget.setPointerCapture(event.pointerId);
      } catch {
        // Fallback when pointer capture is unavailable.
      }
      dragRef.current = { index, startY: event.clientY, startSplits: effectiveSplits };
      setDragging(true);
    },
    onPointerMove: (event: PointerEvent<HTMLDivElement>) => {
      const drag = dragRef.current;
      if (!drag || drag.index !== index) return;
      const height = stackRef.current?.getBoundingClientRect().height ?? 0;
      if (height <= 0) return;
      const dragOpenSum = counsels.reduce(
        (sum, c, idx) => sum + (foldedPanes.has(c.name) ? 0 : (drag.startSplits[idx] ?? 0)),
        0,
      );
      const scale = dragOpenSum > 0 ? dragOpenSum : 1;
      setSplits(dragCounselSplit(drag.startSplits, index, (event.clientY - drag.startY) * scale, height));
    },
    onPointerUp: (event: PointerEvent<HTMLDivElement>) => {
      const drag = dragRef.current;
      if (!drag || drag.index !== index) return;
      dragRef.current = null;
      setDragging(false);
      const height = stackRef.current?.getBoundingClientRect().height ?? 0;
      if (height <= 0) return;
      const dragOpenSum = counsels.reduce(
        (sum, c, idx) => sum + (foldedPanes.has(c.name) ? 0 : (drag.startSplits[idx] ?? 0)),
        0,
      );
      const scale = dragOpenSum > 0 ? dragOpenSum : 1;
      const next = dragCounselSplit(drag.startSplits, index, (event.clientY - drag.startY) * scale, height);
      setSplits(next);
      keepCounselSplits(project, counsels.length, next);
    },
    onPointerCancel: () => {
      dragRef.current = null;
      setDragging(false);
    },
    onKeyDown: (event: KeyboardEvent<HTMLDivElement>) => {
      const step = event.key === "ArrowUp" ? -24 : event.key === "ArrowDown" ? 24 : null;
      if (step === null) return;
      event.preventDefault();
      const height = stackRef.current?.getBoundingClientRect().height ?? 600;
      const next = dragCounselSplit(effectiveSplits, index, step, height);
      setSplits(next);
      keepCounselSplits(project, counsels.length, next);
    },
  });

  const heading = counsels.length > 1 ? `Counsel (${counsels.length})` : "Counsel";

  return (
    <section
      className="workspace-col counsel-col"
      data-column="counsel"
      data-collapsed={collapsed ? "true" : undefined}
      data-autorailed={autoRailed ? "true" : undefined}
      data-resizing={dragging ? "true" : undefined}
      aria-label={counsels.length > 1 ? "Counsel terminals" : "Counsel terminal"}
      onFocusCapture={onFocusColumn}
    >
      <div className="panel-head col-head">
        <h2 className="col-title">{heading}</h2>
        <FoldButton pressed={!collapsed} what="Counsel" to="left" onClick={onToggle} />
      </div>
      {collapsed ? (
        <button type="button" className="col-rail-label" onClick={onToggle} title={`Expand ${heading}`}>
          {heading}
        </button>
      ) : null}
      <div
        className="col-body counsel-stack"
        data-all-collapsed={allCollapsed ? "true" : undefined}
        ref={stackRef}
        style={{ gridTemplateRows: rowsTemplate } as CSSProperties}
      >
        {counsels.map((counsel, idx) => {
          const isFolded = foldedPanes.has(counsel.name);
          const next = counsels[idx + 1];
          const dividerEnabled = !isFolded && next !== undefined && !foldedPanes.has(next.name);
          // The splitter's place, said as the upper pane's share of the two it divides (`P6`).
          const upper = effectiveSplits[idx] ?? 1 / counsels.length;
          const lower = effectiveSplits[idx + 1] ?? 1 / counsels.length;
          const share = upper + lower > 0 ? Math.round((upper / (upper + lower)) * 100) : 50;
          return (
            <Fragment key={counsel.name}>
              <TerminalCard
                bridge={bridge}
                project={project}
                paused={paused}
                archived={archived}
                member={counsel}
                counsels={counsels}
                since={since}
                hostId={hostId}
                bootId={bootId}
                isRemote={isRemote}
                lit={lit === counsel.name}
                collapsed={isFolded}
                onToggleCollapse={() => togglePane(counsel.name)}
                onKeys={() => {
                  onFocusColumn();
                  onLit(counsel.name);
                }}
                onChanged={onChanged}
              />
              {idx < counsels.length - 1 ? (
                <div
                  className="counsel-divider"
                  data-disabled={dividerEnabled ? undefined : "true"}
                  role="separator"
                  aria-orientation="horizontal"
                  aria-label={`Resize @${counsel.name} and @${next?.name ?? "counsel"}`}
                  aria-valuenow={dividerEnabled ? share : undefined}
                  aria-valuemin={dividerEnabled ? 0 : undefined}
                  aria-valuemax={dividerEnabled ? 100 : undefined}
                  tabIndex={dividerEnabled ? 0 : -1}
                  {...(dividerEnabled ? startDrag(idx) : {})}
                />
              ) : null}
            </Fragment>
          );
        })}
      </div>
    </section>
  );
}
