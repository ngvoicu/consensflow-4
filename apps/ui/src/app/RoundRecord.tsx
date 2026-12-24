// One consensus round as it is read back, in the Consensus tab and as a routine's report.

import { type CSSProperties, memo } from "react";
import type { ConsensusEntryKind } from "../bindings/ConsensusEntryKind";
import type { ConsensusRoundView } from "../bindings/ConsensusRoundView";
import type { MemberView } from "../bindings/MemberView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { accentOf, ENTRY_WORDS, isOver } from "./consensus";
import { SafeMarkdown } from "./markdown";
import { Icon, ICONS } from "./parts";

/** A member's own colour, for what is drawn in it. */
export const speaker = (accent: string) => ({ "--speaker": accent }) as CSSProperties;

/** One text on a round, folded to its first words unless asked for whole: who wrote it, in their colour, and for which version. */
const Entry = memo(function Entry({
  member,
  kind,
  version,
  stale,
  body,
  accent,
  unfolded,
}: {
  member: string;
  kind: ConsensusEntryKind;
  version: number;
  stale: boolean;
  body: string;
  accent: string;
  unfolded: boolean;
}) {
  return (
    <li>
      <details className="consensus-entry" data-member={member} data-kind={kind} style={speaker(accent)} open={unfolded}>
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

export function Stale() {
  return (
    <span className="consensus-stale" title="Written before the question was last amended">
      stale
    </span>
  );
}

/** What a round without a text on it says in their place. */
function noTextWords(round: ConsensusRoundView): string {
  if (round.state === "noted") return "Noted for later. Not asked yet.";
  return isOver(round) ? "No replies were recorded." : "No replies yet.";
}

/**
 * One round whole: what the group was sent, what each wrote, and the synthesis where one was saved.
 * `unfolded` shows from the start what each wrote, where that is what is looked for.
 */
export function RoundRecord({ round, regular, unfolded = false }: { round: ConsensusRoundView; regular: readonly MemberView[]; unfolded?: boolean }) {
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
              unfolded={unfolded}
            />
          ))}
        </ul>
      ) : (
        <p className="consensus-empty">{noTextWords(round)}</p>
      )}
    </div>
  );
}

/** One round whole from the host, or why it could not be read. */
export async function readRound(bridge: Bridge, project: string, number: number): Promise<ConsensusRoundView | string> {
  const answer = await ask(bridge, project, { call: "consensusShow", round: number });
  if (!answer.ok) return answer.why;
  return answer.reply.reply === "consensusRound" ? answer.reply.round : `the host answered ${answer.reply.reply}`;
}
