// A project's memory as the person reads it: what the team chose to remember (decisions,
// findings, attempts, verifications), in the board's own words for each. The board's
// `memorySearch` call tells them, best match first and newest first among equals, at most
// {@link MEMORY_SEARCH_LIMIT} to an answer: there is no older page to ask for.

import { useCallback, useEffect, useRef, useState } from "react";
import type { MemoryAttempt } from "../bindings/MemoryAttempt";
import type { MemoryBasis } from "../bindings/MemoryBasis";
import type { MemoryKind } from "../bindings/MemoryKind";
import type { MemoryLimitation } from "../bindings/MemoryLimitation";
import type { MemoryRecordView } from "../bindings/MemoryRecordView";
import type { MemoryTopic } from "../bindings/MemoryTopic";
import type { MemoryVerdict } from "../bindings/MemoryVerdict";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import "../styles/memory.css";

export const MEMORY_KIND_LABELS: Record<MemoryKind, string> = {
  decision: "Decision",
  finding: "Finding",
  attempt: "Attempt",
  verification: "Verification",
};

export const MEMORY_TOPIC_LABELS: Record<MemoryTopic, string> = {
  requirement: "Requirement",
  choice: "Choice",
  change: "Change",
  risk: "Risk",
  test: "Test",
  gap: "Gap",
};

/** What an entry rests on. "Observed" is its author's own word for it: the host verified nothing. */
export const MEMORY_BASIS_LABELS: Record<MemoryBasis, string> = {
  reported: "reported",
  observed: "author observed",
};

export const MEMORY_VERDICT_LABELS: Record<MemoryVerdict, string> = {
  pass: "Pass",
  fail: "Fail",
  inconclusive: "Inconclusive",
  not_run: "Not run",
};

export const MEMORY_ATTEMPT_LABELS: Record<MemoryAttempt, string> = {
  tried: "Tried",
  failed: "Failed",
  succeeded: "Succeeded",
  cancelled: "Cancelled",
};

export const MEMORY_LIMITATION_LABELS: Record<MemoryLimitation, string> = {
  unknown: "Scope unknown",
  partial: "Partial scope",
  sample: "Sample only",
  environment: "Env-limited",
  none_stated: "None stated",
};

/** Each vocabulary in the board's own order, for a list to choose from. */
const wordsOf = <Word extends string>(labels: Record<Word, string>) => Object.keys(labels) as Word[];
export const MEMORY_KINDS = wordsOf(MEMORY_KIND_LABELS);
export const MEMORY_TOPICS = wordsOf(MEMORY_TOPIC_LABELS);
export const MEMORY_BASES = wordsOf(MEMORY_BASIS_LABELS);
export const MEMORY_VERDICTS = wordsOf(MEMORY_VERDICT_LABELS);
export const MEMORY_ATTEMPTS = wordsOf(MEMORY_ATTEMPT_LABELS);
export const MEMORY_LIMITATIONS = wordsOf(MEMORY_LIMITATION_LABELS);

/** The most a summary may hold, in UTF-8 bytes, as the host counts them. */
export const MEMORY_SUMMARY_MAX_BYTES = 1024;
/** The most entries one `memorySearch` answers with, at the most the host allows. */
export const MEMORY_SEARCH_LIMIT = 20;

/** A summary as the host keeps it: each run of whitespace one space, none at either end. */
export function normalizeSummary(text: string): string {
  return text.trim().replace(/\s+/g, " ");
}

/** How many UTF-8 bytes a summary takes once kept: what the host holds against its limit. */
export function summaryBytes(text: string): number {
  return new TextEncoder().encode(normalizeSummary(text)).length;
}

/** A memory entry's handle as the board writes it (`M-12`), or null where `text` is not one. */
export function memoryHandleOf(text: string): string | null {
  const digits = /^m-?(\d+)$/i.exec(text.trim())?.[1];
  return digits !== undefined && Number(digits) > 0 ? `M-${Number(digits)}` : null;
}

/** Why an entry is out of the default search: each one shows only with history asked for. */
export type MemoryRetirement = "withdrawn" | "superseded" | "cancelled";

/** Every reason `record` is no longer current, the weightiest first; none while it is. */
export function retirementsOf(record: MemoryRecordView): MemoryRetirement[] {
  const reasons: MemoryRetirement[] = [];
  if (record.withdrawnAtMs !== undefined) reasons.push("withdrawn");
  if (record.supersededBy !== undefined) reasons.push("superseded");
  if (record.sourceCancelled) reasons.push("cancelled");
  return reasons;
}

/** Who wrote or changed an entry: the person as "you", a team member by name and role. */
export function memoryActor(name: string, role: string): string {
  return role === "person" ? "you" : `@${name} (${role})`;
}

/** How the entries shown are narrowed down. */
export interface MemoryFilters {
  query: string;
  kind: "all" | MemoryKind;
  topic: "all" | MemoryTopic;
  /** Entries since superseded, withdrawn, or of a cancelled task, among the current ones. */
  history: boolean;
}

export const NO_MEMORY_FILTERS: MemoryFilters = { query: "", kind: "all", topic: "all", history: false };

/** Whether the list is narrowed to less than all current entries. History widens it instead. */
export function memoryNarrowed(filters: MemoryFilters): boolean {
  return filters.query !== "" || filters.kind !== "all" || filters.topic !== "all";
}

/** One answer of the board's: the entries it gave, of how many that matched. */
export interface MemoryFound {
  records: MemoryRecordView[];
  total: number;
  /** More matched than were given: the rest are reached by narrowing the search. */
  truncated: boolean;
}

export interface MemorySearch {
  /** The entries last read for these filters, or null before the first answer and after a failure. */
  found: MemoryFound | null;
  loading: boolean;
  problem: string | null;
  refresh: () => void;
}

/**
 * A project's memory under `filters`, read again whenever they or the board change (`change`)
 * and on `refresh`. What was read stays shown while the next answer is on its way; an answer
 * overtaken by a later question lands nowhere.
 */
export function useMemorySearch(bridge: Bridge, project: string, filters: MemoryFilters, change: number): MemorySearch {
  const { query, kind, topic, history } = filters;
  const [found, setFound] = useState<MemoryFound | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [nonce, setNonce] = useState(0);
  const latest = useRef(0);

  useEffect(() => {
    const seq = ++latest.current;
    setLoading(true);
    void ask(bridge, project, {
      call: "memorySearch",
      ...(query ? { query } : {}),
      ...(kind !== "all" ? { kind } : {}),
      ...(topic !== "all" ? { topic } : {}),
      ...(history ? { history } : {}),
      limit: MEMORY_SEARCH_LIMIT,
    }).then((answer) => {
      if (seq !== latest.current) return;
      if (answer.ok && answer.reply.reply === "memorySearch") {
        const { hits, total_matched, truncated } = answer.reply;
        setFound({ records: hits.map((hit) => hit.record), total: total_matched, truncated });
        setProblem(null);
      } else {
        setFound(null);
        setProblem(answer.ok ? `the host answered ${answer.reply.reply}` : answer.why);
      }
      setLoading(false);
    });
    // Gone, or asked anew: no answer to this question lands after.
    return () => {
      latest.current += 1;
    };
  }, [bridge, project, query, kind, topic, history, change, nonce]);

  const refresh = useCallback(() => setNonce((was) => was + 1), []);
  return { found, loading, problem, refresh };
}

/** What an entry is, as chips: its kind and topic, then how its attempt or verification came out. */
export function MemoryChips({ entry }: { entry: Pick<MemoryRecordView, "kind" | "topic" | "verdict" | "attempt"> }) {
  return (
    <>
      <span className="memory-chip" data-kind={entry.kind}>
        {MEMORY_KIND_LABELS[entry.kind]}
      </span>
      <span className="memory-chip" data-topic={entry.topic}>
        {MEMORY_TOPIC_LABELS[entry.topic]}
      </span>
      {entry.verdict ? (
        <span className="memory-chip" data-verdict={entry.verdict}>
          {MEMORY_VERDICT_LABELS[entry.verdict]}
        </span>
      ) : null}
      {entry.attempt ? (
        <span className="memory-chip" data-attempt={entry.attempt}>
          {MEMORY_ATTEMPT_LABELS[entry.attempt]}
        </span>
      ) : null}
    </>
  );
}
