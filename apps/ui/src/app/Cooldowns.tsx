import type { MemberView } from "../bindings/MemberView";
import { useCooldownNow } from "./hooks";
import { limitPlain, type LimitWords, limitWords, type Part, tryAgainWords } from "./words";

/** Words with each clock time in a `<time datetime>`: a time of day, never a countdown. */
export function Words({ parts }: { parts: readonly Part[] }) {
  return (
    <>
      {parts.map((part, index) => {
        if (typeof part === "string") return part;
        const at = new Date(part.ms);
        return (
          <time key={index} dateTime={Number.isFinite(at.getTime()) ? at.toISOString() : undefined}>
            {part.text}
          </time>
        );
      })}
    </>
  );
}

export function LimitLines({ words, className }: { words: LimitWords; className: string }) {
  return <span className={className} data-limit={words.kind}><Words parts={words.line} /></span>;
}

export function TryAgain({ member, name, className = "quiet-button", disabled, onClick }: {
  /** The member it starts. */
  member: string;
  /** Its accessible name: that member's `LimitWords.retry`. */
  name: string;
  className?: string;
  disabled?: boolean;
  onClick: () => void;
}) {
  const own = tryAgainWords(member);
  // The words shown are always in the name: a name that is not this member's is shown whole.
  const shown = name.startsWith(own) ? own : name;
  return (
    <button type="button" className={className} data-retry="true" aria-label={name} disabled={disabled} onClick={onClick}>
      <span title={shown === name ? undefined : name}>{shown}</span>
    </button>
  );
}

/** Each member that has a limit of its own, in the board's order: by member, never by reason. */
function limited(members: readonly MemberView[], nowMs: number) {
  return members.flatMap((member) => {
    const words = limitWords(member, nowMs);
    return words ? [{ member, words }] : [];
  });
}

const named = (rows: ReturnType<typeof limited>) => rows.map(({ member, words }) => `@${member.name}: ${limitPlain(words)}`).join("; ");

/**
 * The collapsed column is one narrow button. It reads "Board · Blocked 1" in amber and
 * "2 limits" in neutral: a count each, with every member and its words in the button's
 * accessible name and in its tooltip.
 */
export function BoardRailReports({ members }: { members: readonly MemberView[] }) {
  const nowMs = useCooldownNow(members);
  const rows = limited(members, nowMs);
  const holds = rows.filter(({ words }) => words.onHold);
  const others = rows.filter(({ words }) => !words.onHold);
  const count = (list: typeof rows, tone: "hold" | "neutral", label: string) =>
    list.length ? (
      <span className="board-rail-report" data-tone={tone} title={named(list)}>
        {" · "}
        {label}
        <span className="visually-hidden">: {named(list)}</span>
      </span>
    ) : null;
  return (
    <>
      {count(holds, "hold", `Blocked ${holds.length}`)}
      {count(others, "neutral", `${others.length} ${others.length === 1 ? "limit" : "limits"}`)}
    </>
  );
}
