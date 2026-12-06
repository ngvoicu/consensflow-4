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
  const allCollapsed = leads.length > 0 && leads.every((lead) => foldedPanes.has(lead.name));
  const rowTracks: string[] = [];
  leads.forEach((lead, idx) => {
    const isFolded = foldedPanes.has(lead.name);
    rowTracks.push(isFolded ? "auto" : `minmax(0, ${(effectiveSplits[idx] ?? 1 / leads.length).toFixed(4)}fr)`);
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
      setSplits(dragLeadSplit(drag.startSplits, index, event.clientY - drag.startY, height));
    },
    onPointerUp: (event: PointerEvent<HTMLDivElement>) => {
      const drag = dragRef.current;
      if (!drag || drag.index !== index) return;
      dragRef.current = null;
      setDragging(false);
      const height = stackRef.current?.getBoundingClientRect().height ?? 0;
      if (height <= 0) return;
      const next = dragLeadSplit(drag.startSplits, index, event.clientY - drag.startY, height);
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
