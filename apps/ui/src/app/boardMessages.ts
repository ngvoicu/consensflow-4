// The board's messages as the person may look them over: every one of them, read or not,
// reached or not, withheld or not. Reading them here marks nothing read: the board's `log`
// call only tells them, oldest first.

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

export interface BoardLog {
  /** The project's whole log, oldest first; null until the first answer for this project. */
  messages: MessageView[] | null;
  /** Why the last read failed; the messages read before it stay. */
  problem: string | null;
  /** A read is under way. */
  loading: boolean;
  refresh: () => void;
}

/**
 * The project's whole log, read again whenever the board changes or `refresh` is pressed.
 * Only the latest read's answer lands; a read again of the same project keeps what was shown
 * until its answer comes, and another project starts from nothing.
 */
export function useBoardLog(bridge: Bridge, project: string, change: number): BoardLog {
  const [held, setHeld] = useState<{ project: string; messages: MessageView[] | null; problem: string | null }>({
    project,
    messages: null,
    problem: null,
  });
  const [loading, setLoading] = useState(true);
  const [nonce, setNonce] = useState(0);
  const latest = useRef(0);

  useEffect(() => {
    const seq = ++latest.current;
    setLoading(true);
    void ask(bridge, project, { call: "log" })
      .then(
        (answer) => {
          if (seq !== latest.current) return;
          if (answer.ok && answer.reply.reply === "log") {
            const messages = answer.reply.messages;
            setHeld({ project, messages, problem: null });
          } else {
            const why = answer.ok ? `the host answered ${answer.reply.reply}` : answer.why;
            setHeld((was) => (was.project === project ? { ...was, problem: why } : { project, messages: null, problem: why }));
          }
        },
        (error: unknown) => {
          if (seq !== latest.current) return;
          const why = error instanceof Error ? error.message : String(error);
          setHeld((was) => (was.project === project ? { ...was, problem: why } : { project, messages: null, problem: why }));
        },
      )
      .finally(() => {
        if (seq === latest.current) setLoading(false);
      });
  }, [bridge, project, change, nonce]);

  // Gone: no answer lands after.
  useEffect(
    () => () => {
      latest.current += 1;
    },
    [],
  );

  const refresh = useCallback(() => setNonce((n) => n + 1), []);
  const ours = held.project === project;
  return { messages: ours ? held.messages : null, problem: ours ? held.problem : null, loading, refresh };
}
