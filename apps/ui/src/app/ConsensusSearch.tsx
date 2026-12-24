import { useEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import type { ConsensusRoundSummary } from "../bindings/ConsensusRoundSummary";
import type { ConsensusRoundView } from "../bindings/ConsensusRoundView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { type FoundRounds, findRounds } from "./consensus";
import { Problem } from "./parts";

const SEARCH_DEBOUNCE_MS = 200;
const PAGE = 20;

/** What was found so far, page by page, and the number the next page is asked below. */
type Found = FoundRounds & { query: string; last: number | undefined };

/**
 * The drawer that finds a round the picker does not show: the older ones while nothing is typed,
 * else every round the words or the number find.
 */
export function ConsensusSearch({
  bridge,
  project,
  rounds,
  recent,
  hasOlder,
  canSearchHost,
  shown,
  onPick,
  onClose,
}: {
  bridge: Bridge;
  project: string;
  /** The rounds the board brought: all there are, on a host that cannot search them. */
  rounds: readonly ConsensusRoundView[];
  /** Those the picker shows already. */
  recent: readonly ConsensusRoundView[];
  /** Whether the project has rounds outside the picker row. */
  hasOlder: boolean;
  canSearchHost: boolean;
  /** The number of the round being read. */
  shown: number;
  onPick: (round: number) => void;
  onClose: () => void;
}) {
  const [typed, setTyped] = useState("");
  /** The search asked for. A new object asks again, though its words are the same. */
  const [asked, setAsked] = useState({ query: "" });
  const [found, setFound] = useState<Found | null>(null);
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState<string | null>(null);
  /** Counts the requests: only the last one's answer is taken. */
  const requestSeq = useRef(0);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const loadOlder = useRef<HTMLButtonElement>(null);

  useEffect(() => input.current?.focus({ preventScroll: true }), []);

  // What is typed is asked for once the typing rests.
  useEffect(() => {
    const query = typed.trim();
    const timer = setTimeout(() => setAsked((was) => (was.query === query ? was : { query })), SEARCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [typed]);

  const { query } = asked;
  const nothingToAsk = query === "" && !hasOlder;

  const load = async (after: Found | null) => {
    const turn = ++requestSeq.current;
    setBusy(true);
    setRefused(null);
    const before = after ? after.last : undefined;
    const page = await (canSearchHost ? searchHost(bridge, project, query, before) : findRounds(rounds, query, before, PAGE));
    if (turn !== requestSeq.current) return;
    setBusy(false);
    if (typeof page === "string") {
      setRefused(page);
      setFound(after);
      return;
    }
    // A round found by its number leads the first page, and may come again in its place on a later one.
    const had = new Set(after?.rounds.map((one) => one.number));
    const next = {
      ...page,
      query,
      rounds: [...(after?.rounds ?? []), ...page.rounds.filter((one) => !had.has(one.number))],
      last: page.rounds.at(-1)?.number,
    };
    const drawn = list.current?.childElementCount ?? 0;
    const hadFocus = loadOlder.current !== null && loadOlder.current === document.activeElement;
    flushSync(() => setFound(next));
    // The button goes with the last page: the keyboard goes on from the first round it brought.
    if (hadFocus && !loadOlder.current) {
      (list.current?.children[drawn]?.querySelector("button") ?? input.current)?.focus();
    }
  };

  // Reads the first page when the drawer opens, or when what it asks for changes.
  useEffect(() => {
    if (nothingToAsk) {
      setFound(null);
      setBusy(false);
      setRefused(null);
      return;
    }
    void load(null);
    return () => {
      requestSeq.current++;
    };
  }, [bridge, project, canSearchHost, asked, nothingToAsk]);

  const inPicker = new Set(recent.map((one) => one.number));
  const listed = found?.query === "" ? found.rounds.filter((one) => !inPicker.has(one.number)) : (found?.rounds ?? []);
  const said = nothingToAsk
    ? "Every round is in the row above. Type to search what they say."
    : busy && !found
      ? "Searching…"
      : !found
        ? null
        : found.query === ""
          ? "Older rounds"
          : found.total === 0
            ? `No round matches “${found.query}”.`
            : `${found.total} ${found.total === 1 ? "match" : "matches"}`;

  return (
    <div
      className="consensus-search"
      role="search"
      aria-label="Search rounds"
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          onClose();
        }
      }}
    >
      <input
        ref={input}
        type="search"
        aria-label="Search rounds by number or text"
        placeholder="Search #number or text…"
        value={typed}
        maxLength={256}
        autoComplete="off"
        spellCheck={false}
        onChange={(event) => setTyped(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter") setAsked({ query: typed.trim() });
        }}
      />
      <p className="consensus-empty" role="status">
        {said}
      </p>
      {refused ? <Problem>{refused}</Problem> : null}
      {listed.length > 0 ? (
        <div className="consensus-found" aria-busy={busy}>
          <ul ref={list} aria-label="Rounds found">
            {listed.map((one) => (
              <li key={one.number}>
                <FoundRound round={one} current={one.number === shown} onPick={() => onPick(one.number)} />
              </li>
            ))}
          </ul>
          {found?.hasMore ? (
            <button ref={loadOlder} type="button" className="quiet-button" aria-disabled={busy} onClick={() => (busy ? undefined : void load(found))}>
              {busy ? "Loading…" : "Load older"}
            </button>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

/** One page of the host's search, or why there is none. */
async function searchHost(bridge: Bridge, project: string, query: string, before: number | undefined): Promise<FoundRounds | string> {
  const answer = await ask(bridge, project, {
    call: "consensusSearch",
    ...(query === "" ? {} : { query }),
    ...(before === undefined ? {} : { before }),
    limit: PAGE,
  });
  if (!answer.ok) return answer.why;
  const { reply } = answer;
  if (reply.reply !== "consensusSearch") return `the host answered ${reply.reply}`;
  return { rounds: reply.rounds, total: reply.total_matches, hasMore: reply.has_more };
}

function FoundRound({ round, current, onPick }: { round: ConsensusRoundSummary; current: boolean; onPick: () => void }) {
  return (
    <button type="button" data-round={round.number} data-state={round.state} aria-current={current ? "true" : undefined} title={round.title} onClick={onPick}>
      <span className="consensus-number">#{round.number}</span>
      <span className="consensus-found-title">{round.title}</span>
      <span className="consensus-pill">{round.state}</span>
      <span className="consensus-found-facts">
        {round.targetedCount > 0 ? `${round.answeredCount} of ${round.targetedCount} answered` : "not asked"}
        {round.hasSynthesis ? <span className="consensus-found-synthesis"> · synthesis</span> : null}
      </span>
    </button>
  );
}
