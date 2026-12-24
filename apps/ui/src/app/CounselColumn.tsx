import { type CSSProperties, Fragment, type KeyboardEvent, type PointerEvent, useEffect, useId, useRef, useState } from "react";
import { flushSync } from "react-dom";
import type { ConsensusView } from "../bindings/ConsensusView";
import type { MemberView } from "../bindings/MemberView";
import type { Bridge } from "../host/bridge";
import { accentOf, activeRound, hiddenTabNeeds, splitCounsels } from "./consensus";
import { ConsensusPanel } from "./ConsensusPanel";
import { COUNSEL_DIVIDER, counselResizePair, dragCounselSplit, keep, keepCounselSplits, kept, keptCounselSplits } from "./layout";
import { FoldButton } from "./parts";
import type { RecoveryContext } from "./RecoveryActions";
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

/** The two panes a divider resizes, by their place in the stack. */
type ResizePair = NonNullable<ReturnType<typeof counselResizePair>>;

/** Height, in CSS pixels, a press of an arrow key moves a divider. */
const KEY_STEP = 24;

/** The Consensus tab's own key: no team member's name starts with an @. */
const CONSENSUS_TAB = "@consensus";

/** The ids that tie a tab to what it shows, under the column's own `scope`. */
const tabId = (scope: string, tab: string) => `${scope}-tab-${tab}`;
const roundsId = (scope: string) => `${scope}-rounds`;
const terminalId = (scope: string, member: string) => `${scope}-terminal-${member}`;

/**
 * The tabs of a project with a Consensus Coordinator: the group's, then one for each Counsel with
 * whether it takes part or is private. A tab not looked at says when its terminal needs the person.
 */
function CounselTabs({
  scope,
  coordinator,
  regular,
  consensus,
  tab,
  onTab,
}: {
  scope: string;
  coordinator: MemberView;
  regular: readonly MemberView[];
  consensus: ConsensusView | null | undefined;
  tab: string;
  onTab: (tab: string) => void;
}) {
  const live = activeRound(consensus);
  const tabs = [
    {
      key: CONSENSUS_TAB,
      label: "Consensus",
      place: null,
      needs: hiddenTabNeeds(coordinator, null),
      accent: undefined,
      shows: `${roundsId(scope)} ${terminalId(scope, coordinator.name)}`,
    },
    ...regular.map((one) => ({
      key: one.name,
      label: `@${one.name}`,
      place: one.inConsensus ? "in group" : "private",
      needs: hiddenTabNeeds(one, live),
      accent: { "--speaker": accentOf(one.name, regular) } as CSSProperties,
      shows: terminalId(scope, one.name),
    })),
  ];
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const at = tabs.findIndex((one) => one.key === tab);
    const last = tabs.length - 1;
    const to = { ArrowLeft: at === 0 ? last : at - 1, ArrowRight: at === last ? 0 : at + 1, Home: 0, End: last }[event.key];
    const next = to === undefined ? undefined : tabs[to];
    if (to === undefined || !next) return;
    event.preventDefault();
    onTab(next.key);
    event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="tab"]')[to]?.focus();
  };
  return (
    <div className="counsel-tabs" role="tablist" aria-label="Consensus and Counsels" onKeyDown={onKeyDown}>
      {tabs.map(({ key, label, place, needs, accent, shows }) => {
        const selected = key === tab;
        const attention = selected ? null : needs;
        return (
          <button
            key={key}
            type="button"
            role="tab"
            id={tabId(scope, key)}
            aria-controls={shows}
            className="counsel-tab"
            data-member={place === null ? coordinator.name : key}
            data-attention={attention ? "true" : undefined}
            aria-selected={selected}
            tabIndex={selected ? 0 : -1}
            title={attention ? `${label} needs you: ${attention}` : label}
            style={accent}
            onClick={() => onTab(key)}
          >
            <span className="counsel-tab-name">{label}</span>
            {place ? (
              <span className="counsel-tab-place" data-place={place}>
                {place}
              </span>
            ) : null}
            {attention ? (
              <span className="counsel-tab-dot">
                <span className="visually-hidden">needs you: {attention}</span>
              </span>
            ) : null}
          </button>
        );
      })}
    </div>
  );
}

/**
 * Optional far-left stacked Counsel column (one to three independent private advisors; project
 * stays read-only) with per-pane collapse and a resize divider for each two open panes that
 * follow one another, whatever is folded between them (`counselResizePair`): with the middle of
 * three folded, the first divider resizes the top pane against the bottom one. Collapsing hides
 * `.col-body` via CSS `display: none`, and every pane and divider stays mounted under its
 * Counsel's name, so a Counsel PTY pane never unmounts or replays (`#17`, `#30`, `CCB-20`).
 *
 * With a Consensus Coordinator on the team the same panes are shown one at a time, by tab: the
 * others are hidden the same way, in the same place, so neither a tab nor the Coordinator's
 * coming and going unmounts a terminal.
 */
export function CounselColumn({
  bridge,
  project,
  paused = false,
  archived = false,
  counsels,
  consensus,
  canSearchConsensus = true,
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
  recovery,
}: {
  bridge: Bridge;
  project: string;
  paused?: boolean | undefined;
  /** Archived, and so paused: its terminals say to restore it first. */
  archived?: boolean | undefined;
  counsels: MemberView[];
  /** The project's rounds; none on a project that asked the group nothing. */
  consensus?: ConsensusView | null | undefined;
  /** False on a host from before it could search them, which brings every round. */
  canSearchConsensus?: boolean | undefined;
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
  recovery?: RecoveryContext | undefined;
}) {
  const stackRef = useRef<HTMLDivElement>(null);
  const [splits, setSplits] = useState<number[]>(() => keptCounselSplits(project, counsels.length));
  const [foldedPanes, setFoldedPanes] = useState<Set<string>>(() => readFoldedPanes(project));
  const dragRef = useRef<(ResizePair & { startY: number; startSplits: number[]; pairPx: number }) | null>(null);
  const [dragging, setDragging] = useState(false);
  const { coordinator, regular } = splitCounsels(counsels);
  const scope = useId();
  const [pickedTab, setTab] = useState(CONSENSUS_TAB);
  // A Counsel that left the team leaves the group's tab in its place.
  const tab = regular.some((one) => one.name === pickedTab) ? pickedTab : CONSENSUS_TAB;
  /** The last reveal answered: folding the column and opening it again does not bring its tab back. */
  const revealed = useRef<number | null>(null);

  const focusTerminal = (name: string) =>
    stackRef.current
      ?.querySelector<HTMLElement>(`.terminal-card[data-member="${CSS.escape(name)}"] .xterm-helper-textarea`)
      ?.focus({ preventScroll: true });

  /** Opens a team member's tab with the keyboard in its terminal, which takes none while it is not drawn. */
  const openTab = (name: string) => {
    flushSync(() => setTab(name === coordinator?.name ? CONSENSUS_TAB : name));
    focusTerminal(name);
  };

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
      if (coordinator && revealed.current !== reveal.n) {
        openTab(reveal.member);
      } else {
        focusTerminal(reveal.member);
      }
      revealed.current = reveal.n;
    });
    return () => cancelAnimationFrame(frame);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reveal?.n, collapsed]);

  const effectiveSplits = splits.length === counsels.length ? splits : keptCounselSplits(project, counsels.length);
  const folded = counsels.map((counsel) => foldedPanes.has(counsel.name));
  const openCount = folded.filter((isFolded) => !isFolded).length;
  const allCollapsed = counsels.length > 0 && openCount === 0;
  const openSplitSum = effectiveSplits.reduce((sum, share, idx) => sum + (folded[idx] ? 0 : share), 0);
  // A divider under each pane but the last: one that resizes a pair of open panes, or only space.
  const pairs = counsels.slice(0, -1).map((_, idx) => counselResizePair(folded, idx));
  const rowsTemplate = counsels
    .flatMap((_, idx) => [
      folded[idx] ? "max-content" : `minmax(0, ${(((effectiveSplits[idx] ?? 0) / openSplitSum) * 100).toFixed(4)}fr)`,
      ...(idx < counsels.length - 1 ? [pairs[idx] ? `${COUNSEL_DIVIDER}px` : "6px"] : []),
    ])
    .join(" ");

  /** The height two panes fill together now: the room the divider between them divides. */
  const pairHeight = ({ upper, lower }: ResizePair) => {
    const panes = [...(stackRef.current?.children ?? [])].filter((child) => child.classList.contains("terminal-card"));
    return (panes[upper]?.getBoundingClientRect().height ?? 0) + (panes[lower]?.getBoundingClientRect().height ?? 0);
  };

  /** A divider's resizing of its pair: by drag, and by the arrow keys a step at a time. */
  const resizing = (pair: ResizePair) => ({
    onPointerDown: (event: PointerEvent<HTMLDivElement>) => {
      event.preventDefault();
      try {
        event.currentTarget.setPointerCapture(event.pointerId);
      } catch {
        // Fallback when pointer capture is unavailable.
      }
      // The pair's height stays as it is while the two trade it: measured once, at the press.
      dragRef.current = { ...pair, startY: event.clientY, startSplits: effectiveSplits, pairPx: pairHeight(pair) };
      setDragging(true);
    },
    onPointerMove: (event: PointerEvent<HTMLDivElement>) => {
      const drag = dragRef.current;
      if (!drag || drag.upper !== pair.upper) return;
      setSplits(dragCounselSplit(drag.startSplits, drag.upper, drag.lower, event.clientY - drag.startY, drag.pairPx));
    },
    onPointerUp: (event: PointerEvent<HTMLDivElement>) => {
      const drag = dragRef.current;
      if (!drag || drag.upper !== pair.upper) return;
      dragRef.current = null;
      setDragging(false);
      const next = dragCounselSplit(drag.startSplits, drag.upper, drag.lower, event.clientY - drag.startY, drag.pairPx);
      setSplits(next);
      keepCounselSplits(project, counsels.length, next);
    },
    onPointerCancel: () => {
      dragRef.current = null;
      setDragging(false);
    },
    onKeyDown: (event: KeyboardEvent<HTMLDivElement>) => {
      const step = event.key === "ArrowUp" ? -KEY_STEP : event.key === "ArrowDown" ? KEY_STEP : null;
      if (step === null) return;
      event.preventDefault();
      const next = dragCounselSplit(effectiveSplits, pair.upper, pair.lower, step, pairHeight(pair));
      setSplits(next);
      keepCounselSplits(project, counsels.length, next);
    },
  });

  const heading = regular.length > 1 ? `Counsel (${regular.length})` : "Counsel";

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
        data-tabbed={coordinator ? "true" : undefined}
        data-all-collapsed={!coordinator && allCollapsed ? "true" : undefined}
        ref={stackRef}
        style={coordinator ? undefined : { gridTemplateRows: rowsTemplate }}
      >
        {coordinator ? (
          <Fragment key="consensus">
            <CounselTabs scope={scope} coordinator={coordinator} regular={regular} consensus={consensus} tab={tab} onTab={setTab} />
            <ConsensusPanel
              // Another project's rounds have the same numbers: nothing picked or found is kept for them.
              key={project}
              bridge={bridge}
              project={project}
              consensus={consensus}
              canSearch={canSearchConsensus}
              regular={regular}
              panel={{ id: roundsId(scope), labelledBy: tabId(scope, CONSENSUS_TAB), hidden: tab !== CONSENSUS_TAB }}
              onOpen={openTab}
              onChanged={onChanged}
            />
          </Fragment>
        ) : null}
        {counsels.map((counsel, idx) => {
          const pair = pairs[idx] ?? null;
          // The splitter's place, said as the upper pane's share of the two it divides (`P6`).
          const upper = effectiveSplits[idx] ?? 0;
          const lower = pair ? (effectiveSplits[pair.lower] ?? 0) : 0;
          const itsTab = counsel === coordinator ? CONSENSUS_TAB : counsel.name;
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
                collapsed={!coordinator && folded[idx]}
                panel={coordinator ? { id: terminalId(scope, counsel.name), labelledBy: tabId(scope, itsTab), hidden: tab !== itsTab } : undefined}
                onToggleCollapse={coordinator ? undefined : () => togglePane(counsel.name)}
                onKeys={() => {
                  onFocusColumn();
                  onLit(counsel.name);
                }}
                onChanged={onChanged}
                recovery={recovery}
              />
              {coordinator || idx === counsels.length - 1 ? null : pair ? (
                <div
                  className="counsel-divider"
                  role="separator"
                  aria-orientation="horizontal"
                  aria-label={`Resize @${counsel.name} and @${counsels[pair.lower]?.name}`}
                  aria-valuenow={Math.round((upper / (upper + lower)) * 100)}
                  aria-valuemin={0}
                  aria-valuemax={100}
                  tabIndex={0}
                  {...resizing(pair)}
                />
              ) : (
                // The same element, kept in place: only space while it has no two open panes to resize.
                <div className="counsel-divider" data-disabled="true" aria-hidden="true" />
              )}
            </Fragment>
          );
        })}
      </div>
    </section>
  );
}
