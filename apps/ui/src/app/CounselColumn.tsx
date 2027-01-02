import { type CSSProperties, type KeyboardEvent, useEffect, useId, useRef, useState } from "react";
import { flushSync } from "react-dom";
import type { ConsensusView } from "../bindings/ConsensusView";
import type { MemberView } from "../bindings/MemberView";
import type { ProjectView } from "../bindings/ProjectView";
import type { Bridge } from "../host/bridge";
import { accentOf, activeRound, hiddenTabNeeds, splitCounsels } from "./consensus";
import { ConsensusPanel } from "./ConsensusPanel";
import { useUnreadLaunchWarning } from "./MemberNote";
import { FoldButton } from "./parts";
import type { RecoveryContext } from "./RecoveryActions";
import { TerminalCard } from "./TerminalCard";

/** The Consensus tab's own key: no team member's name starts with an @. */
const CONSENSUS_TAB = "@consensus";

/** The ids that tie a tab to what it shows, under the column's own `scope`. */
const tabId = (scope: string, tab: string) => `${scope}-tab-${tab}`;
const roundsId = (scope: string) => `${scope}-rounds`;
const terminalId = (scope: string, member: string) => `${scope}-terminal-${member}`;

/**
 * One tab for each Counsel, and before them the group's where the project has a Consensus
 * Coordinator: each then says whether it takes part or is private. A tab not looked at says when
 * its terminal needs the person.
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
  coordinator: MemberView | null;
  regular: readonly MemberView[];
  consensus: ConsensusView | null | undefined;
  tab: string;
  onTab: (tab: string) => void;
}) {
  const live = coordinator ? activeRound(consensus) : null;
  const unreadWarning = useUnreadLaunchWarning();
  const needsOf = (one: MemberView, round: typeof live) => hiddenTabNeeds(one, round) ?? (unreadWarning(one) ? "Launch warning" : null);
  const tabs = regular.map((one) => ({
    key: one.name,
    member: one.name,
    label: `@${one.name}`,
    place: coordinator ? (one.inConsensus ? "in group" : "private") : null,
    needs: needsOf(one, live),
    accent: { "--speaker": accentOf(one.name, regular) } as CSSProperties | undefined,
    shows: terminalId(scope, one.name),
  }));
  if (coordinator) {
    tabs.unshift({
      key: CONSENSUS_TAB,
      member: coordinator.name,
      label: "Consensus",
      place: null,
      needs: needsOf(coordinator, null),
      accent: undefined,
      shows: `${roundsId(scope)} ${terminalId(scope, coordinator.name)}`,
    });
  }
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
    <div className="counsel-tabs" role="tablist" aria-label={coordinator ? "Consensus and Counsels" : "Counsels"} onKeyDown={onKeyDown}>
      {tabs.map(({ key, member, label, place, needs, accent, shows }) => {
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
            data-kind={key === CONSENSUS_TAB ? "consensus" : undefined}
            data-member={member}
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
 * Optional far-left Counsel column: up to `COUNSEL_CAP` independent private advisors (the project
 * stays read-only), and the Consensus Coordinator where the team has one. A Counsel alone fills it; two
 * or more, or a Coordinator, are shown one at a time by tab. Every terminal stays mounted under
 * its Counsel's name, those not looked at and those of a collapsed column hidden by
 * `display: none`: no tab, and no member's coming or going, unmounts or replays another's
 * terminal (`#17`, `#30`, `CCB-20`).
 */
export function CounselColumn({
  bridge,
  project,
  projects,
  paused = false,
  closed = false,
  archived = false,
  counsels,
  consensus,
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
  projects?: readonly ProjectView[] | undefined;
  paused?: boolean | undefined;
  closed?: boolean | undefined;
  /** Archived, and so paused: its terminals say to restore it first. */
  archived?: boolean | undefined;
  counsels: MemberView[];
  /** The project's rounds; none on a project that asked the group nothing. */
  consensus?: ConsensusView | null | undefined;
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
  const { coordinator, regular } = splitCounsels(counsels);
  const scope = useId();
  const [pickedTab, setTab] = useState<string | null>(null);
  const tabbed = coordinator !== null || regular.length > 1;
  // Until one is picked, and once the one picked left the team: the group's tab, else the first Counsel's.
  const tab = regular.find((one) => one.name === pickedTab)?.name ?? (coordinator ? CONSENSUS_TAB : (regular[0]?.name ?? null));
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
    if (!reveal || collapsed) return;
    if (!counsels.some((c) => c.name === reveal.member)) return;
    const frame = requestAnimationFrame(() => {
      if (revealed.current !== reveal.n) {
        openTab(reveal.member);
      } else {
        focusTerminal(reveal.member);
      }
      revealed.current = reveal.n;
    });
    return () => cancelAnimationFrame(frame);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reveal?.n, collapsed]);

  const heading = regular.length > 1 ? `Counsel (${regular.length})` : "Counsel";

  return (
    <section
      className="workspace-col counsel-col"
      data-column="counsel"
      data-collapsed={collapsed ? "true" : undefined}
      data-autorailed={autoRailed ? "true" : undefined}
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
      <div className="col-body counsel-stack" ref={stackRef}>
        {tabbed && tab !== null ? (
          <CounselTabs scope={scope} coordinator={coordinator} regular={regular} consensus={consensus} tab={tab} onTab={setTab} />
        ) : null}
        {coordinator ? (
          <ConsensusPanel
            // Another project's rounds have the same numbers: nothing picked or found is kept for them.
            key={project}
            bridge={bridge}
            project={project}
            consensus={consensus}
            regular={regular}
            panel={{ id: roundsId(scope), labelledBy: tabId(scope, CONSENSUS_TAB), hidden: tab !== CONSENSUS_TAB }}
            onOpen={openTab}
            onChanged={onChanged}
          />
        ) : null}
        {counsels.map((counsel) => {
          const itsTab = counsel === coordinator ? CONSENSUS_TAB : counsel.name;
          return (
            <TerminalCard
              key={counsel.name}
              bridge={bridge}
              project={project}
              projects={projects}
              paused={paused}
              closed={closed}
              archived={archived}
              member={counsel}
              counsels={counsels}
              since={since}
              hostId={hostId}
              bootId={bootId}
              isRemote={isRemote}
              lit={lit === counsel.name}
              panel={tabbed ? { id: terminalId(scope, counsel.name), labelledBy: tabId(scope, itsTab), hidden: tab !== itsTab } : undefined}
              onKeys={() => {
                onFocusColumn();
                onLit(counsel.name);
              }}
              onChanged={onChanged}
              recovery={recovery}
            />
          );
        })}
      </div>
    </section>
  );
}
