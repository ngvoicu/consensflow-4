import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import { useCooldownNow } from "./hooks";
import { CELL_HOLDS } from "./lanes";
import { limitMember, limitPlain, type LimitWords, limitWords, type Part, restingNames, tryAgainWords } from "./words";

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

/**
 * A member's limit as every view draws it, from the one formatter: its heading and facts, what
 * the host did with the refused attempt, and what its slot does next. Amber (`data-tone="hold"`)
 * only while a task or a seat is on hold. `announce` gives a hold's line to a screen reader as
 * it appears, once: its words do not change while it stands. One view per page asks for it.
 */
export function LimitLines({ words, className, next = true, announce = false }: {
  words: LimitWords; className: string; next?: boolean; announce?: boolean;
}) {
  return (
    <span className={className} data-limit={words.kind} data-tone={words.onHold ? "hold" : "neutral"}>
      <span className="limit-line">
        <strong className="limit-heading">{words.heading}</strong>
        <Words parts={words.line.slice(1)} />
      </span>
      {/* A space between the lines: each is a line of its own on screen, and separate words when read or copied. */}
      {words.coverage ? " " : null}
      {words.coverage ? (
        <span className="limit-coverage" role={announce && words.onHold ? "status" : undefined}>
          {words.coverage}
        </span>
      ) : null}
      {next && words.next ? " " : null}
      {next && words.next ? <span className="limit-next">{words.next}</span> : null}
    </span>
  );
}

/**
 * Try again, as every view draws it. Its accessible name is the formatter's ("Try @w3 again now:
 * resumes T-9"), and the words shown are the start of that name, the member's own: saying what is
 * on the button names it, and a backup's button says its backup. What the name adds is in a tip
 * on the words, for a pointer; never on the button, where it would be read after its name again.
 */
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
 * The collapsed column is one narrow button. It reads "Board · 1 on hold" in amber and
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
      {count(holds, "hold", `${holds.length} on hold`)}
      {count(others, "neutral", `${others.length} ${others.length === 1 ? "limit" : "limits"}`)}
    </>
  );
}

/**
 * Visible even when a role is folded or a member's row is below the fold: one row for each
 * member with a limit of its own. Only the member whose own attempt was refused has one, so a
 * backup that took its task over is not listed for it.
 */
export function Cooldowns({ board, nowMs, announce = false }: { board: BoardView; nowMs: number; announce?: boolean }) {
  const inLine = new Map<string, string[]>();
  for (const task of board.tasks) {
    if (task.state !== "lined") continue;
    for (const name of restingNames(task, nowMs)) {
      const ids = inLine.get(name) ?? [];
      ids.push(task.id);
      inLine.set(name, ids);
    }
  }
  const rows = limited(board.members, nowMs);
  if (!rows.length) return null;
  return (
    <ul className="board-cooldowns" aria-label="Limits and holds" data-hold={rows.some(({ words }) => words.onHold) ? "true" : undefined}>
      {rows.map(({ member, words }) => {
        const waiting = inLine.get(member.name);
        return (
          <li key={member.name} data-limit-member={member.name}>
            <span className="cooldown-member">
              {limitMember(member.name, member)}
              {waiting ? <span className="cooldown-tasks">{waiting.length > CELL_HOLDS ? `${waiting.length} tasks` : waiting.join(", ")} in line</span> : null}
            </span>{" "}
            <LimitLines words={words} className="strip-limit" announce={announce} />
          </li>
        );
      })}
    </ul>
  );
}
