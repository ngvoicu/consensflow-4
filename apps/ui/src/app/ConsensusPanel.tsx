import { type CSSProperties, memo, useEffect, useId, useRef, useState } from "react";
import { flushSync } from "react-dom";
import type { BoardCall } from "../bindings/BoardCall";
import type { ConsensusEntryKind } from "../bindings/ConsensusEntryKind";
import type { ConsensusRoundView } from "../bindings/ConsensusRoundView";
import type { ConsensusView } from "../bindings/ConsensusView";
import type { MemberView } from "../bindings/MemberView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { accentOf, activeRound, canSkip, ENTRY_WORDS, isOver, isStale, liveWords, needsPerson, recentRounds, repliesOf, roundToShow } from "./consensus";
import { ConsensusSearch } from "./ConsensusSearch";
import { keep, kept } from "./layout";
import { SafeMarkdown } from "./markdown";
import { Icon, ICONS, Problem, type TabPanel } from "./parts";

const openKey = (project: string) => `counsel.consensus.open.${project}`;

const speaker = (accent: string) => ({ "--speaker": accent }) as CSSProperties;

type RoundCall = Extract<BoardCall, { call: "consensusSkip" | "consensusSummarizeNow" }> & { round: number };

/** One text on a round, folded to its first words: who wrote it, in their colour, and for which version. */
const Entry = memo(function Entry({
  member,
  kind,
  version,
  stale,
  body,
  accent,
}: {
  member: string;
  kind: ConsensusEntryKind;
  version: number;
  stale: boolean;
  body: string;
  accent: string;
}) {
  return (
    <li>
      <details className="consensus-entry" data-member={member} data-kind={kind} style={speaker(accent)}>
        <summary>
          <Icon paths={ICONS.fold} />
          <span className="consensus-who">@{member}</span>
          <span className="consensus-kind">{ENTRY_WORDS[kind]}</span>
          <span className="consensus-version">v{version}</span>
          {stale ? <Stale /> : null}
          <span className="consensus-preview" aria-hidden="true">{body.replace(/[*`]/g, "")}</span>
        </summary>
        <div className="thread-body">
          <SafeMarkdown text={body} />
        </div>
      </details>
    </li>
  );
});

function Stale() {
  return (
    <span className="consensus-stale" title="Written before the question was last amended">
      stale
    </span>
  );
}

/** The active round at a glance: its topic, who still owes a reply, and the two ways to go on without waiting. */
function LiveRound({
  round,
  regular,
  busy,
  onOpen,
  onCall,
}: {
  round: ConsensusRoundView;
  regular: readonly MemberView[];
  busy: boolean;
  onOpen: (member: string) => void;
  onCall: (call: RoundCall) => void;
}) {
  const sealed = round.openedAtMs === undefined;
  const { targetedCount, answeredCount } = repliesOf(round);
  return (
    <section className="consensus-live" aria-label={`Active round ${round.number}`}>
      <header className="consensus-live-head">
        <span className="consensus-number">#{round.number}</span>
        <h3 className="consensus-title" title={round.title}>
          {round.title}
        </h3>
        <span className="consensus-version">v{round.version}</span>
        <span className="consensus-progress" role="status">
          {answeredCount} of {targetedCount} answered · {sealed ? "sealed" : "opened"}
        </span>
        {sealed ? (
          <button
            type="button"
            className="quiet-button"
            disabled={busy}
            title="Open the positions given so far to the Coordinator, without waiting for the rest"
            onClick={() => onCall({ call: "consensusSummarizeNow", round: round.number })}
          >
            Summarize now
          </button>
        ) : null}
      </header>
      <ul className="consensus-checklist">
        {round.participants.map((one) => (
          <li
            key={one.member}
            className="consensus-participant"
            data-member={one.member}
            data-state={one.liveState}
            data-attention={needsPerson(one) ? "true" : undefined}
            style={speaker(accentOf(one.member, regular))}
          >
            {regular.some((member) => member.name === one.member) ? (
              <button type="button" className="consensus-who" title={`Open @${one.member}'s terminal`} onClick={() => onOpen(one.member)}>
                @{one.member}
              </button>
            ) : (
              <span className="consensus-who">@{one.member}</span>
            )}
            <span className="consensus-state">{liveWords(one)}</span>
            {isStale(one, round) ? <Stale /> : null}
            {canSkip(one) ? (
              <button
                type="button"
                className="quiet-button"
                aria-label={`Skip @${one.member}`}
                title={`Go on without @${one.member}'s reply`}
                disabled={busy}
                onClick={() => onCall({ call: "consensusSkip", round: round.number, member: one.member })}
              >
                Skip
              </button>
            ) : null}
          </li>
        ))}
      </ul>
    </section>
  );
}

/** One round whole: what the group was sent, what each wrote, and the synthesis where one was saved. */
function RoundRecord({ round, regular }: { round: ConsensusRoundView; regular: readonly MemberView[] }) {
  return (
    <div className="consensus-record" data-round={round.number}>
      <div className="consensus-asked">
        <h4>
          {round.title}
          {round.parent !== undefined ? <span className="consensus-version">continues #{round.parent}</span> : null}
        </h4>
        <span className="consensus-label">Question</span>
        <div className="thread-body" data-part="question">
          <SafeMarkdown text={round.question} />
        </div>
        {round.context.trim() !== "" ? (
          <>
            <span className="consensus-label">Context</span>
            <div className="thread-body" data-part="context">
              <SafeMarkdown text={round.context} />
            </div>
          </>
        ) : null}
      </div>
      {round.synthesis ? (
        <section className="consensus-synthesis" aria-label={`Synthesis of round ${round.number}`}>
          <span className="consensus-label">Synthesis</span>
          <div className="thread-body">
            <SafeMarkdown text={round.synthesis} />
          </div>
        </section>
      ) : null}
      {round.entries.length > 0 ? (
        <ul className="consensus-entries" aria-label={`What the Counsels wrote on round ${round.number}`}>
          {round.entries.map((entry, at) => (
            <Entry
              // Entries are only ever added at the end.
              key={at}
              member={entry.member}
              kind={entry.kind}
              version={entry.version}
              stale={entry.version < round.version}
              body={entry.body}
              accent={accentOf(entry.member, regular)}
            />
          ))}
        </ul>
      ) : (
        <p className="consensus-empty">{round.state === "noted" ? "Noted for later. Not asked yet." : "No replies yet."}</p>
      )}
    </div>
  );
}

/** One round whole from the host, or why it could not be read. */
async function readRound(bridge: Bridge, project: string, number: number): Promise<ConsensusRoundView | string> {
  const answer = await ask(bridge, project, { call: "consensusShow", round: number });
  if (!answer.ok) return answer.why;
  return answer.reply.reply === "consensusRound" ? answer.reply.round : `the host answered ${answer.reply.reply}`;
}

/**
 * What the Consensus tab shows over the Coordinator's terminal: the active round's checklist,
 * always, and under it the rounds' record, folded until asked for so the terminal keeps the room.
 * The last rounds are a press away; an older one is searched for, and read from the host when picked.
 */
export function ConsensusPanel({
  bridge,
  project,
  consensus,
  canSearch,
  regular,
  panel,
  onOpen,
  onChanged,
}: {
  bridge: Bridge;
  project: string;
  consensus: ConsensusView | null | undefined;
  /** The host searches the rounds, and so may have more of them than `consensus` holds. */
  canSearch: boolean;
  /** The Counsels beside the Coordinator, in the order of their tabs. */
  regular: readonly MemberView[];
  panel: TabPanel;
  /** Shows a participant's own terminal. */
  onOpen: (member: string) => void;
  onChanged: () => void;
}) {
  const [open, setOpen] = useState(() => kept(openKey(project)) === "open");
  /** Kept as it was last read, as the board brings only the last rounds. */
  const [picked, setPicked] = useState<ConsensusRoundView | null>(null);
  const [searching, setSearching] = useState(false);
  /** The older round being read from the host, and why where it could not be. */
  const [reading, setReading] = useState<{ round: number; why?: string } | null>(null);
  /** Counts what was picked: an older round that arrives after another was picked is dropped. */
  const showSeq = useRef(0);
  const [busy, setBusy] = useState(false);
  /** Why the host refused, and the round it was asked of: on another round it is not shown. */
  const [refused, setRefused] = useState<{ round: number; why: string } | null>(null);
  const recordId = useId();
  const searchId = useId();
  const picker = useRef<HTMLElement>(null);
  const searchToggle = useRef<HTMLButtonElement>(null);
  const drawer = useRef<HTMLDivElement>(null);
  const root = useRef<HTMLDivElement>(null);

  const rounds = consensus?.rounds ?? [];
  const total = consensus?.totalRounds ?? rounds.length;
  const recent = recentRounds(rounds);
  const hasOlder = total > recent.length;
  const live = activeRound(consensus);
  const shown = roundToShow(rounds, picked);

  // Of many rounds the row shows a few: the one shown is kept among them.
  useEffect(() => {
    if (open && !panel.hidden) {
      picker.current?.querySelector('[aria-current="true"]')?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    }
  }, [open, panel.hidden, shown?.number]);

  // A picked round goes on changing until it is over: it is taken from the board while it is there,
  // and read again on the board's news once it is not.
  useEffect(() => {
    if (!picked) return;
    const { number } = picked;
    const here = rounds.find((round) => round.number === number);
    if (here || isOver(picked)) {
      setReading((was) => (was && was.round === number ? null : was));
      setPicked(here ?? picked);
      return;
    }
    let latest = true;
    const turn = showSeq.current;
    void readRound(bridge, project, number).then((round) => {
      if (!latest || turn !== showSeq.current) return;
      const failed = typeof round === "string";
      // What is said of another round, asked for meanwhile, stays.
      setReading((was) => (was && was.round !== number ? was : failed ? { round: number, why: round } : null));
      if (!failed) setPicked(round);
    });
    return () => {
      latest = false;
    };
  }, [consensus]);

  const pick = (round: ConsensusRoundView) => {
    showSeq.current++;
    setReading(null);
    // The active round is followed, not picked: the next one opened is then shown in its place.
    setPicked(round.state === "active" ? null : round);
  };

  /** Brings the row of rounds to the panel's top: what was asked for is under it, and the panel is short. */
  const scrollToRow = () => {
    const row = picker.current?.getBoundingClientRect();
    if (root.current && row) root.current.scrollTop += row.top - root.current.getBoundingClientRect().top - 8;
  };

  /** Shows a round that was searched for in the drawer's place, and takes the keyboard to it. */
  const showFound = (round: ConsensusRoundView) => {
    const hadFocus = drawer.current?.contains(document.activeElement);
    flushSync(() => {
      pick(round);
      setSearching(false);
    });
    scrollToRow();
    if (hadFocus) picker.current?.querySelector<HTMLElement>('[aria-current="true"]')?.focus({ preventScroll: true });
  };

  const pickFound = async (number: number) => {
    const here = rounds.find((round) => round.number === number);
    if (here) {
      showFound(here);
      return;
    }
    const turn = ++showSeq.current;
    setReading({ round: number });
    const round = await readRound(bridge, project, number);
    if (turn !== showSeq.current) return;
    if (typeof round === "string") {
      setReading({ round: number, why: round });
    } else {
      showFound(round);
    }
  };

  const act = async (call: RoundCall) => {
    setBusy(true);
    setRefused(null);
    const answer = await ask(bridge, project, call);
    setBusy(false);
    if (!answer.ok) {
      setRefused({ round: call.round, why: answer.why });
    }
    // A refusal may be the first news that the round moved on.
    onChanged();
  };

  return (
    <div ref={root} className="consensus-panel" role="tabpanel" id={panel.id} aria-labelledby={panel.labelledBy} hidden={panel.hidden}>
      {live ? (
        <LiveRound round={live} regular={regular} busy={busy} onOpen={onOpen} onCall={(call) => void act(call)} />
      ) : (
        <p className="consensus-empty">
          {regular.some((one) => one.inConsensus)
            ? "No active round. Bring the Coordinator a question below."
            : "No Counsel takes part yet. Choose who does in Project settings."}
        </p>
      )}
      {refused && refused.round === live?.number ? <Problem>{refused.why}</Problem> : null}
      {shown ? (
        <section className="consensus-rounds" aria-label="Consensus rounds">
          <button
            type="button"
            className="consensus-toggle"
            aria-expanded={open}
            aria-controls={recordId}
            onClick={() => {
              setOpen(!open);
              setSearching(false);
              keep(openKey(project), open ? "folded" : "open");
            }}
          >
            <Icon paths={ICONS.fold} />
            Question, positions and syntheses
            <span className="consensus-version">
              {total} {total === 1 ? "round" : "rounds"}
            </span>
          </button>
          <div id={recordId} hidden={!open}>
            {open ? (
              <>
                <div className="consensus-picker-row">
                  <nav className="consensus-picker" aria-label="Rounds" ref={picker}>
                    {(recent.some((round) => round.number === shown.number) ? recent : [...recent, shown]).map((round) => (
                      <button
                        key={round.number}
                        type="button"
                        data-state={round.state}
                        aria-current={round.number === shown.number ? "true" : undefined}
                        title={round.title}
                        onClick={() => pick(round)}
                      >
                        #{round.number} <span className="consensus-pill">{round.state}</span>
                      </button>
                    ))}
                  </nav>
                  {total > 1 ? (
                    <button
                      ref={searchToggle}
                      type="button"
                      className="quiet-button"
                      aria-expanded={searching}
                      aria-controls={searchId}
                      onClick={() => {
                        flushSync(() => setSearching(!searching));
                        if (!searching) scrollToRow();
                      }}
                    >
                      {hasOlder ? "Search older…" : "Search"}
                    </button>
                  ) : null}
                </div>
                <div id={searchId} ref={drawer} hidden={!searching}>
                  {searching ? (
                    <ConsensusSearch
                      bridge={bridge}
                      project={project}
                      rounds={rounds}
                      recent={recent}
                      hasOlder={hasOlder}
                      canSearchHost={canSearch}
                      shown={shown.number}
                      onPick={(number) => void pickFound(number)}
                      onClose={() => {
                        flushSync(() => setSearching(false));
                        searchToggle.current?.focus();
                      }}
                    />
                  ) : null}
                </div>
                {reading?.why ? (
                  <Problem>
                    Could not load #{reading.round}: {reading.why}
                  </Problem>
                ) : reading ? (
                  <p className="consensus-empty" role="status">
                    Loading #{reading.round}…
                  </p>
                ) : null}
                <RoundRecord key={shown.number} round={shown} regular={regular} />
              </>
            ) : null}
          </div>
        </section>
      ) : null}
    </div>
  );
}
