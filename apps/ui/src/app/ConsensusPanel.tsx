import { type CSSProperties, memo, useEffect, useId, useRef, useState } from "react";
import type { BoardCall } from "../bindings/BoardCall";
import type { ConsensusEntryKind } from "../bindings/ConsensusEntryKind";
import type { ConsensusRoundView } from "../bindings/ConsensusRoundView";
import type { ConsensusView } from "../bindings/ConsensusView";
import type { MemberView } from "../bindings/MemberView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { accentOf, activeRound, canSkip, ENTRY_WORDS, isStale, liveWords, needsPerson, roundToShow } from "./consensus";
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
  const targeted = round.participants.filter((one) => one.role === "targeted");
  const answered = targeted.filter((one) => one.status === "answered").length;
  return (
    <section className="consensus-live" aria-label={`Active round ${round.number}`}>
      <header className="consensus-live-head">
        <span className="consensus-number">#{round.number}</span>
        <h3 className="consensus-title" title={round.title}>
          {round.title}
        </h3>
        <span className="consensus-version">v{round.version}</span>
        <span className="consensus-progress" role="status">
          {answered} of {targeted.length} answered · {sealed ? "sealed" : "opened"}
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

/**
 * What the Consensus tab shows over the Coordinator's terminal: the active round's checklist,
 * always, and under it every round's record, folded until asked for so the terminal keeps the room.
 */
export function ConsensusPanel({
  bridge,
  project,
  consensus,
  regular,
  panel,
  onOpen,
  onChanged,
}: {
  bridge: Bridge;
  project: string;
  consensus: ConsensusView | null | undefined;
  /** The Counsels beside the Coordinator, in the order of their tabs. */
  regular: readonly MemberView[];
  panel: TabPanel;
  /** Shows a participant's own terminal. */
  onOpen: (member: string) => void;
  onChanged: () => void;
}) {
  const [open, setOpen] = useState(() => kept(openKey(project)) === "open");
  const [picked, setPicked] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  /** Why the host refused, and the round it was asked of: on another round it is not shown. */
  const [refused, setRefused] = useState<{ round: number; why: string } | null>(null);
  const recordId = useId();
  const picker = useRef<HTMLElement>(null);

  const rounds = consensus?.rounds ?? [];
  const live = activeRound(consensus);
  const shown = roundToShow(rounds, picked);

  // Of many rounds the row shows a few: the one shown is kept among them.
  useEffect(() => {
    if (open && !panel.hidden) {
      picker.current?.querySelector('[aria-current="true"]')?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    }
  }, [open, panel.hidden, shown?.number]);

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
    <div className="consensus-panel" role="tabpanel" id={panel.id} aria-labelledby={panel.labelledBy} hidden={panel.hidden}>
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
              keep(openKey(project), open ? "folded" : "open");
            }}
          >
            <Icon paths={ICONS.fold} />
            Question, positions and syntheses
            <span className="consensus-version">
              {rounds.length} {rounds.length === 1 ? "round" : "rounds"}
            </span>
          </button>
          <div id={recordId} hidden={!open}>
            {open ? (
              <>
                <nav className="consensus-picker" aria-label="Rounds" ref={picker}>
                  {rounds.map((round) => (
                    <button
                      key={round.number}
                      type="button"
                      data-state={round.state}
                      aria-current={round.number === shown.number ? "true" : undefined}
                      title={round.title}
                      // The active round is followed, not picked: the next one opened is then shown in its place.
                      onClick={() => setPicked(round.state === "active" ? null : round.number)}
                    >
                      #{round.number} <span className="consensus-pill">{round.state}</span>
                    </button>
                  ))}
                </nav>
                <RoundRecord key={shown.number} round={shown} regular={regular} />
              </>
            ) : null}
          </div>
        </section>
      ) : null}
    </div>
  );
}
