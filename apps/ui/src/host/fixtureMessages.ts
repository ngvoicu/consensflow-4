// The made-up board's messages: every one said on it, the one waiting for you, and copies to Counsel.

import type { BoardCall } from "../bindings/BoardCall";
import type { HostResponse } from "../bindings/HostResponse";
import type { MessageView } from "../bindings/MessageView";
import { minute, refused } from "./fixtureBoard";

/** The Chief's question waiting in your inbox: the one message unread for you. */
const ASKED_YOU: MessageView = { id: "m-11", from: "chief", fromRole: "chief", to: "you", taskId: "T-6", kind: "question", body: "Should reminders go out at 08:00 local time, or at one fixed hour for everyone?", replyTo: null, createdAtMs: minute(140) };

/**
 * Every message on the made-up board, oldest first, as `logPage` tells them: read ones, a question
 * and its answer, one waiting for your approval, one declined, and the two unread the board counts
 * (yours, and w1's, noted as not having reached its terminal).
 */
const LOG: MessageView[] = [
  { id: "m-1", from: "chief", fromRole: "chief", to: "w1", taskId: "T-2", kind: "task", body: "Shopping list API: add, check off, clear. Keep the routes beside the pantry ones.", replyTo: null, createdAtMs: minute(0), readAtMs: minute(1) },
  { id: "m-2", from: "w1", fromRole: "worker", to: "chief", taskId: "T-2", kind: "result", body: "Done: three routes, 64 tests pass.", replyTo: null, createdAtMs: minute(48), readAtMs: minute(49) },
  { id: "m-3", from: "chief", fromRole: "chief", to: "w2", taskId: "T-5", kind: "task", body: "Quantities with decimals round to whole numbers: find where the page formats them and fix it.", replyTo: null, createdAtMs: minute(52), readAtMs: minute(52) },
  { id: "m-4", from: "chief", fromRole: "chief", to: "w1", taskId: "T-4", kind: "task", body: "Shopping list page: add, check off, clear done, against the list API.", replyTo: null, createdAtMs: minute(55), readAtMs: minute(56) },
  { id: "m-5", from: "w1", fromRole: "worker", to: "chief", taskId: "T-4", kind: "question", body: "Should \"Clear done\" ask before it clears?", replyTo: null, createdAtMs: minute(71), readAtMs: minute(72) },
  { id: "m-6", from: "chief", fromRole: "chief", to: "w1", taskId: "T-4", kind: "answer", body: "No: clear at once, and offer Undo for a few seconds.", replyTo: "m-5", createdAtMs: minute(74), readAtMs: minute(75) },
  { id: "m-7", from: "w2", fromRole: "worker", to: "chief", taskId: "T-5", kind: "result", body: "Formatting keeps one decimal; 3 tests added.", replyTo: null, createdAtMs: minute(96), readAtMs: minute(98) },
  { id: "m-8", from: "board", fromRole: null, to: "w1", taskId: "T-4", kind: "nudge", body: "Still on T-4? Say where it stands.", replyTo: null, createdAtMs: minute(110), withheld: "declined" },
  { id: "m-9", from: "chief", fromRole: "chief", to: "w3", taskId: "T-6", kind: "task", body: "Store each household's time zone: add households.time_zone (an IANA name) and fill it at sign-up.", replyTo: null, createdAtMs: minute(124), withheld: "pending" },
  { id: "m-10", from: "w1", fromRole: "worker", to: "chief", taskId: "T-4", kind: "note", body: "The page is up; checking off works. Running the tests next.", replyTo: null, createdAtMs: minute(131), readAtMs: minute(133) },
  ASKED_YOU,
  { id: "m-12", from: "you", fromRole: null, to: "w1", taskId: "T-4", kind: "note", body: "Use the pantry page's buttons on this page too.", replyTo: null, createdAtMs: minute(146), unreached: true },
];

/** The host's own bounds on a page of the log: none or 0 asks for 200, and no page is over 500. */
const LOG_PAGE_DEFAULT = 200;
const LOG_PAGE_MOST = 500;
const messageNumber = (id: string) => Number(/^m-(\d+)$/.exec(id)?.[1] ?? Number.NaN);

/**
 * One page of {@link LOG} as the host reads it: the task's messages only when one is named,
 * those before `before_id` only when it is given, the latest `limit` of them oldest first, and
 * whether older ones are left.
 */
export function fixtureLogPage(call: { task_id?: string; before_id?: string; limit?: number }): { messages: MessageView[]; has_more: boolean } {
  const want = call.limit === undefined || call.limit === 0 ? LOG_PAGE_DEFAULT : Math.min(call.limit, LOG_PAGE_MOST);
  const before = call.before_id === undefined ? Number.POSITIVE_INFINITY : messageNumber(call.before_id);
  const candidates = LOG.filter((message) => (call.task_id === undefined || message.taskId === call.task_id) && messageNumber(message.id) < before);
  return { messages: candidates.slice(Math.max(0, candidates.length - want)), has_more: candidates.length > want };
}

export class FixtureMessages {
  private lastNumber = LOG.length;

  answer(call: Extract<BoardCall, { call: "inbox" | "logPage" | "counselCopy" }>): HostResponse {
    switch (call.call) {
      case "inbox":
        return { kind: "board", reply: { reply: "inbox", brief: null, standing: null, more: 0, again: false, messages: [ASKED_YOU] } };
      // Every message, read or not, a page at a time, for a task's thread or the whole board; marks nothing read.
      case "logPage":
        return { kind: "board", reply: { reply: "logPage", ...fixtureLogPage(call) } };
      case "counselCopy": {
        const trimmed = call.body.trim();
        if (!trimmed) {
          return refused("a copy to Counsel cannot be empty");
        }
        const source = call.source?.trim().split(/\s+/).filter(Boolean).join(" ") ?? "";
        const body = source ? `[Copy shared by the user — ${source}]\n\n${trimmed}` : `[Copy shared by the user]\n\n${trimmed}`;
        const sent: MessageView = {
          id: `m-${++this.lastNumber}`,
          from: "you",
          fromRole: null,
          to: call.to,
          taskId: null,
          kind: "note",
          body,
          replyTo: null,
          createdAtMs: Date.now(),
        };
        return { kind: "board", reply: { reply: "message", message: sent } };
      }
    }
  }
}
