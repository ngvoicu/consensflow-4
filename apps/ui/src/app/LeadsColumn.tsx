import { type CSSProperties, Fragment, type KeyboardEvent, type PointerEvent, useEffect, useRef, useState } from "react";
import type { MemberView } from "../bindings/MemberView";
import type { Bridge } from "../host/bridge";
import { dragLeadSplit, keep, keepLeadSplits, kept, keptLeadSplits, LEAD_DIVIDER } from "./layout";

const foldedKey = (project: string) => `leads.folded.${project}`;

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
import { FoldButton } from "./parts";
import { TerminalCard } from "./TerminalCard";

/**
 * Far-left stacked Leads column (1..3 Leads with vertical resize dividers).
 * When collapsed or auto-railed, hides `.col-body` via CSS `display: none` so mounted
 * Lead PTY panes never unmount or replay (`#17`, `#30`).
 */
export function LeadsColumn({
  bridge,
  project,
  paused = false,
  leads,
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
  leads: MemberView[];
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
  const [splits, setSplits] = useState<number[]>(() => keptLeadSplits(leads.length));
  const [foldedPanes, setFoldedPanes] = useState<Set<string>>(() => readFoldedPanes(project));
  const dragRef = useRef<{ index: number; startY: number; startSplits: number[] } | null>(null);
  const [dragging, setDragging] = useState(false);

  // Reload saved vertical splits when lead count changes.
  useEffect(() => {
    setSplits(keptLeadSplits(leads.length));
  }, [leads.length]);

  // Reload folded individual panes when switching projects.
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

  // Focus a revealed lead terminal (auto-unfolding it if collapsed into a horizontal bar).
  useEffect(() => {
    if (!reveal || collapsed) return;
    if (!leads.some((lead) => lead.name === reveal.member)) return;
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

  const effectiveSplits = splits.length === leads.length ? splits : keptLeadSplits(leads.length);
  const openCount = leads.reduce((count, lead) => count + (foldedPanes.has(lead.name) ? 0 : 1), 0);
  const allCollapsed = leads.length > 0 && openCount === 0;
  const openSplitSum = leads.reduce(
    (sum, lead, idx) => sum + (foldedPanes.has(lead.name) ? 0 : (effectiveSplits[idx] ?? 1 / leads.length)),
    0,
  );
  // Normalize open `fr` tracks to sum to 100fr (always >> 1): in CSS Grid, when flexible
  // factors sum to < 1.0 (e.g. collapsing one of two 0.5fr panes), the open pane only gets
  // a fraction of leftover height and CSS Grid stretches `auto` collapsed rows into the rest.
  // Using `max-content` for collapsed rows also prevents track stretching.
  const rowTracks: string[] = [];
  leads.forEach((lead, idx) => {
    const isFolded = foldedPanes.has(lead.name);
    if (isFolded) {
      rowTracks.push("max-content");
    } else {
      const weight =
        openSplitSum > 0
          ? ((effectiveSplits[idx] ?? 1 / leads.length) / openSplitSum) * 100
          : 100 / Math.max(1, openCount);
      rowTracks.push(`minmax(0, ${weight.toFixed(4)}fr)`);
    }
    if (idx < leads.length - 1) {
      const nextLead = leads[idx + 1];
      const bothOpen = !isFolded && nextLead !== undefined && !foldedPanes.has(nextLead.name);
      rowTracks.push(bothOpen ? `${LEAD_DIVIDER}px` : "6px");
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
      const dragOpenSum = leads.reduce(
        (sum, lead, idx) => sum + (foldedPanes.has(lead.name) ? 0 : (drag.startSplits[idx] ?? 0)),
        0,
      );
      const scale = dragOpenSum > 0 ? dragOpenSum : 1;
      setSplits(dragLeadSplit(drag.startSplits, index, (event.clientY - drag.startY) * scale, height));
    },
    onPointerUp: (event: PointerEvent<HTMLDivElement>) => {
      const drag = dragRef.current;
      if (!drag || drag.index !== index) return;
      dragRef.current = null;
      setDragging(false);
      const height = stackRef.current?.getBoundingClientRect().height ?? 0;
      if (height <= 0) return;
      const dragOpenSum = leads.reduce(
        (sum, lead, idx) => sum + (foldedPanes.has(lead.name) ? 0 : (drag.startSplits[idx] ?? 0)),
        0,
      );
      const scale = dragOpenSum > 0 ? dragOpenSum : 1;
      const next = dragLeadSplit(drag.startSplits, index, (event.clientY - drag.startY) * scale, height);
      setSplits(next);
      keepLeadSplits(leads.length, next);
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
      const next = dragLeadSplit(effectiveSplits, index, step, height);
      setSplits(next);
      keepLeadSplits(leads.length, next);
    },
  });

  const hasLead = leads.some((m) => m.role === "lead");
  const hasCounsel = leads.some((m) => m.role === "counsel");
  const heading =
    hasLead && hasCounsel
      ? `Leads & Counsel (${leads.length})`
      : hasCounsel
        ? "Counsel"
        : `Leads${leads.length > 1 ? ` (${leads.length})` : ""}`;
  const railLabel = hasLead && hasCounsel ? "Leads & Counsel" : hasCounsel ? "Counsel" : "Leads";
  let leadCounter = 0;

  return (
    <section
      className="workspace-col leads-col"
      data-column="leads"
      data-collapsed={collapsed ? "true" : undefined}
      data-autorailed={autoRailed ? "true" : undefined}
      data-resizing={dragging ? "true" : undefined}
      aria-label={hasCounsel && !hasLead ? "Counsel terminal" : "Leads terminals"}
      onFocusCapture={onFocusColumn}
    >
      <div className="panel-head col-head">
        <h2 className="col-title">{heading}</h2>
        <FoldButton pressed={!collapsed} what="leads" to="left" onClick={onToggle} />
      </div>
      {collapsed ? (
        <button type="button" className="col-rail-label" onClick={onToggle} title={`Expand ${railLabel}`}>
          {railLabel}
        </button>
      ) : null}
      <div
        className="col-body lead-stack"
        data-all-collapsed={allCollapsed ? "true" : undefined}
        ref={stackRef}
        style={{ gridTemplateRows: rowsTemplate } as CSSProperties}
      >
        {leads.map((lead, idx) => {
          const seatIdx = lead.role === "lead" ? leadCounter++ : undefined;
          const isFolded = foldedPanes.has(lead.name);
          const nextLead = leads[idx + 1];
          const dividerEnabled = !isFolded && nextLead !== undefined && !foldedPanes.has(nextLead.name);
          return (
            <Fragment key={lead.name}>
              <TerminalCard
                bridge={bridge}
                project={project}
                paused={paused}
                member={lead}
                inHand
                since={since}
                hostId={hostId}
                bootId={bootId}
                isRemote={isRemote}
                lit={lit === lead.name}
                leadIndex={seatIdx}
                collapsed={isFolded}
                onToggleCollapse={() => togglePane(lead.name)}
                onKeys={() => {
                  onFocusColumn();
                  onLit(lead.name);
                }}
                onChanged={onChanged}
              />
              {idx < leads.length - 1 ? (
                <div
                  className="lead-divider"
                  data-disabled={dividerEnabled ? undefined : "true"}
                  role="separator"
                  aria-orientation="horizontal"
                  aria-label={`Resize @${lead.name} and @${nextLead?.name ?? "member"}`}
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
