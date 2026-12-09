// The board's messages as the person may look them over: every one of them, read or not,
// reached or not, withheld or not. Reading them here marks nothing read: the board's `logPage`
// call only tells them, a page at a time, oldest first within the page.

import { useCallback, useEffect, useRef, useState } from "react";
import type { MessageKind } from "../bindings/MessageKind";
import type { MessageView } from "../bindings/MessageView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";

/** What a time that cannot be placed reads as: not a number, or past the last day a Date holds. */
export const UNKNOWN_TIME = "—";

/** Formats epoch milliseconds as `YYYY-MM-DD HH:MM` UTC, or {@link UNKNOWN_TIME}. */
export function formatUtcTime(ms: number): string {
  const d = new Date(ms);
  if (!Number.isFinite(d.getTime())) {
    return UNKNOWN_TIME;
  }
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getUTCFullYear()}-${pad(d.getUTCMonth() + 1)}-${pad(d.getUTCDate())} ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())}`;
}

/**
 * Formats epoch milliseconds as `YYYY-MM-DD HH:MM` in this computer's own time zone, or
 * {@link UNKNOWN_TIME}. Built from the date's local parts, so it reads the same in every locale.
 */
export function formatLocalTime(ms: number): string {
  const d = new Date(ms);
  if (!Number.isFinite(d.getTime())) {
    return UNKNOWN_TIME;
  }
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** Where a message stands on its way to its recipient. */
export type DeliveryStatus = "pending" | "declined" | "replaced" | "read" | "unreached" | "unread";

/**
 * How a message stands, in this order: withheld (and why) before everything, then read, then
 * noted as not having reached its recipient's terminal, else unread.
 */
export function deliveryStatusOf(message: MessageView): DeliveryStatus {
  if (message.withheld === "pending") return "pending";
  if (message.withheld === "declined") return "declined";
  if (message.withheld === "replaced") return "replaced";
  if (message.readAtMs !== undefined) return "read";
  if (message.unreached === true) return "unreached";
  return "unread";
}

export const DELIVERY_LABELS: Record<DeliveryStatus, string> = {
  pending: "Pending approval",
  declined: "Declined",
  replaced: "Replaced",
  read: "Read",
  unreached: "Unreached",
  unread: "Unread",
};

/** A kind as the board's own words say it. */
export const KIND_LABELS: Record<MessageKind, string> = {
  task: "task",
  result: "result",
  question: "question",
  answer: "answer",
  note: "note",
  nudge: "reminder",
  handover: "hand-over",
};

export const MESSAGE_KINDS: readonly MessageKind[] = ["task", "result", "question", "answer", "note", "nudge", "handover"];

export type StatusFilter = "all" | "undelivered" | "read" | "unread" | "unreached" | "withheld" | "pending" | "declined" | "replaced";

export const STATUS_FILTERS: ReadonlyArray<{ value: StatusFilter; label: string }> = [
  { value: "all", label: "All statuses" },
  { value: "undelivered", label: "Not read / withheld" },
  { value: "read", label: "Read" },
  { value: "unread", label: "Unread" },
  { value: "unreached", label: "Unreached" },
  { value: "withheld", label: "Withheld (all)" },
  { value: "pending", label: "Pending approval" },
  { value: "declined", label: "Declined" },
  { value: "replaced", label: "Replaced" },
];

export type MessageOrder = "newest" | "oldest";

export interface MessageFilters {
  status: StatusFilter;
  /** `"all"`, or a name the message is from or to. */
  member: string;
  /** `"all"`, `"none"` (no task), or a task's id. */
  task: string;
  kind: "all" | MessageKind;
  query: string;
  order: MessageOrder;
}

export const NO_FILTERS: MessageFilters = { status: "all", member: "all", task: "all", kind: "all", query: "", order: "newest" };

/** True when any filter narrows the list (the order narrows nothing). */
export function filtersActive(filters: MessageFilters): boolean {
  return filters.status !== "all" || filters.member !== "all" || filters.task !== "all" || filters.kind !== "all" || filters.query.trim() !== "";
}

function statusMatches(filter: StatusFilter, status: DeliveryStatus): boolean {
  switch (filter) {
    case "all":
      return true;
    case "undelivered":
      return status !== "read";
    case "withheld":
      return status === "pending" || status === "declined" || status === "replaced";
    default:
      return status === filter;
  }
}

/**
 * The messages the filters let through, in the order asked for. The log's own order is the
 * board's order, oldest first; newest first is that order reversed, so messages made in the
 * same millisecond keep their sequence.
 */
export function filterBoardMessages(messages: readonly MessageView[], filters: Partial<MessageFilters> = {}): MessageView[] {
  const { status = "all", member = "all", task = "all", kind = "all", query = "", order = "newest" } = filters;
  const needle = query.trim().toLowerCase();
  const kept = messages.filter((message) => {
    if (!statusMatches(status, deliveryStatusOf(message))) return false;
    if (member !== "all" && message.from !== member && message.to !== member) return false;
    if (task === "none" ? message.taskId !== null : task !== "all" && message.taskId !== task) return false;
    if (kind !== "all" && message.kind !== kind) return false;
    if (needle !== "") {
      const haystack = [message.id, message.body, message.from, message.to, message.taskId ?? ""];
      if (!haystack.some((field) => field.toLowerCase().includes(needle))) return false;
    }
    return true;
  });
  return order === "newest" ? kept.reverse() : kept;
}

/** Task ids in their numbers' order: `T-2` before `T-10`; ids without a number last, by name. */
export function compareTaskIds(a: string, b: string): number {
  const number = (id: string) => {
    const found = /(\d+)$/.exec(id);
    return found ? Number(found[1]) : Number.POSITIVE_INFINITY;
  };
  const byNumber = number(a) - number(b);
  if (byNumber !== 0 && !Number.isNaN(byNumber)) return byNumber;
  return a.localeCompare(b);
}

export function sortTaskIds(ids: Iterable<string>): string[] {
  return [...new Set(ids)].sort(compareTaskIds);
}

export interface DeliverySummary {
  total: number;
  unread: number;
  unreached: number;
  withheld: number;
}

/** How many messages stand where: unread and unreached are each their own; withheld counts all three reasons. */
export function deliverySummary(messages: readonly MessageView[]): DeliverySummary {
  const summary: DeliverySummary = { total: messages.length, unread: 0, unreached: 0, withheld: 0 };
  for (const message of messages) {
    const status = deliveryStatusOf(message);
    if (status === "unread") summary.unread += 1;
    else if (status === "unreached") summary.unreached += 1;
    else if (status !== "read") summary.withheld += 1;
  }
  return summary;
}

/** How many messages one read of the board's log brings: the latest page, or the next older one. */
export const LOG_PAGE_LIMIT = 200;

export interface BoardLog {
  /**
   * What is loaded of the log, oldest first: the latest page, and every older page loaded since
   * with {@link BoardLog.loadOlder}. Null until the first answer for this project (and task).
   */
  messages: MessageView[] | null;
  /** Why the last read of the latest page failed; the messages read before it stay. */
  problem: string | null;
  /** A read of the latest page is under way. */
  loading: boolean;
  /** Older messages than the oldest loaded are on the board. */
  hasMore: boolean;
  /** A read of the next older page is under way. */
  loadingOlder: boolean;
  /** Why the last read of an older page failed; what was loaded stays, and loading again may be tried. */
  olderProblem: string | null;
  /** Reads the page before the oldest loaded message, and puts it in front. Does nothing when there is none, or one is on its way. */
  loadOlder: () => void;
  refresh: () => void;
}

interface Held {
  /** Whose log this is: the project, and the task when only its messages are read. */
  key: string;
  messages: MessageView[] | null;
  problem: string | null;
  hasMore: boolean;
  /** Older pages were loaded in front of the latest: a fresh latest page is merged in, not put in their place. */
  extended: boolean;
  olderProblem: string | null;
}

const keyOf = (project: string, taskId: string | undefined) => `${project}\u0000${taskId ?? ""}`;
const empty = (key: string, problem: string | null = null): Held => ({ key, messages: null, problem, hasMore: false, extended: false, olderProblem: null });
const failure = (error: unknown) => (error instanceof Error ? error.message : String(error));

/**
 * A fresh latest page over what is held. With older pages loaded and the page overlapping what
 * is shown, the older ones stay in front and the page takes the place of everything from its
 * first shared message on, so each message's receipts are the fresh ones; whether more are
 * older stays the oldest page's word. Else (nothing older loaded, no overlap, or the page
 * reaching back past all that is held) the page is all there is, with its own word.
 */
export function mergeLatestPage(held: Pick<Held, "messages" | "hasMore" | "extended">, page: MessageView[], pageHasMore: boolean): { messages: MessageView[]; hasMore: boolean; extended: boolean } {
  if (held.extended && held.messages && held.messages.length > 0) {
    const fresh = new Set(page.map((message) => message.id));
    const from = held.messages.findIndex((message) => fresh.has(message.id));
    if (from > 0) {
      return { messages: [...held.messages.slice(0, from), ...page], hasMore: held.hasMore, extended: true };
    }
  }
  return { messages: page, hasMore: pageHasMore, extended: false };
}

/**
 * The project's log, or one task's part of it, a page at a time: the latest page is read again
 * whenever the board changes or `refresh` is pressed, and older pages are put in front on
 * asking. Only the latest read's answer lands; a read again of the same log keeps what was
 * shown until its answer comes, and another project or task starts from nothing.
 */
export function useBoardLog(bridge: Bridge, project: string, change: number, options: { taskId?: string | undefined } = {}): BoardLog {
  const taskId = options.taskId;
  const key = keyOf(project, taskId);
  const [held, setHeld] = useState<Held>(() => empty(key));
  const [loading, setLoading] = useState(true);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [nonce, setNonce] = useState(0);
  const latest = useRef(0);
  const older = useRef(0);
  const olderInFlight = useRef(false);

  // Another log, or the same one through another bridge: an older page still on its way for
  // the last one lands nowhere.
  useEffect(() => {
    older.current += 1;
    olderInFlight.current = false;
    setLoadingOlder(false);
  }, [bridge, key]);

  useEffect(() => {
    const seq = ++latest.current;
    setLoading(true);
    const failed = (why: string) => setHeld((was) => (was.key === key ? { ...was, problem: why } : empty(key, why)));
    void ask(bridge, project, { call: "logPage", ...(taskId ? { task_id: taskId } : {}), limit: LOG_PAGE_LIMIT })
      .then(
        (answer) => {
          if (seq !== latest.current) return;
          if (answer.ok && answer.reply.reply === "logPage") {
            const { messages, has_more } = answer.reply;
            setHeld((was) => {
              const base = was.key === key ? was : empty(key);
              // An older page on its way joins what is shown now: what it joins stays.
              const merged = mergeLatestPage({ ...base, extended: base.extended || olderInFlight.current }, messages, has_more);
              return { ...base, ...merged, problem: null };
            });
          } else {
            failed(answer.ok ? `the host answered ${answer.reply.reply}` : answer.why);
          }
        },
        (error: unknown) => {
          if (seq === latest.current) failed(failure(error));
        },
      )
      .finally(() => {
        if (seq === latest.current) setLoading(false);
      });
  }, [bridge, project, taskId, key, change, nonce]);

  // Gone: no answer lands after.
  useEffect(
    () => () => {
      latest.current += 1;
      older.current += 1;
    },
    [],
  );

  const ours = held.key === key;
  const messages = ours ? held.messages : null;
  const hasMore = ours && held.hasMore;
  const oldest = messages?.[0]?.id;

  const loadOlder = useCallback(() => {
    if (!hasMore || oldest === undefined || olderInFlight.current) return;
    const seq = ++older.current;
    olderInFlight.current = true;
    setLoadingOlder(true);
    setHeld((was) => (was.key === key ? { ...was, olderProblem: null } : was));
    // It lands only on the log it was asked for, still starting where it was asked from: a
    // fresh latest page that took the place of everything since leaves it nothing to join.
    const landed = (update: (was: Held) => Held) => setHeld((was) => (was.key === key && was.messages?.[0]?.id === oldest ? update(was) : was));
    void ask(bridge, project, { call: "logPage", ...(taskId ? { task_id: taskId } : {}), before_id: oldest, limit: LOG_PAGE_LIMIT })
      .then(
        (answer) => {
          if (seq !== older.current) return;
          if (answer.ok && answer.reply.reply === "logPage") {
            const { messages: page, has_more } = answer.reply;
            landed((was) => {
              const shown = was.messages ?? [];
              const have = new Set(shown.map((message) => message.id));
              const before = page.filter((message) => !have.has(message.id));
              return { ...was, messages: [...before, ...shown], hasMore: has_more, extended: true, olderProblem: null };
            });
          } else {
            const why = answer.ok ? `the host answered ${answer.reply.reply}` : answer.why;
            landed((was) => ({ ...was, olderProblem: why }));
          }
        },
        (error: unknown) => {
          if (seq === older.current) landed((was) => ({ ...was, olderProblem: failure(error) }));
        },
      )
      .finally(() => {
        if (seq === older.current) {
          olderInFlight.current = false;
          setLoadingOlder(false);
        }
      });
  }, [bridge, project, taskId, key, hasMore, oldest]);

  const refresh = useCallback(() => setNonce((n) => n + 1), []);
  return {
    messages,
    problem: ours ? held.problem : null,
    loading,
    hasMore,
    loadingOlder: ours && loadingOlder,
    olderProblem: ours ? held.olderProblem : null,
    loadOlder,
    refresh,
  };
}
