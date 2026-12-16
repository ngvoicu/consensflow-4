// A stand-in for the host, for looking at the screens in a plain browser with no host and
// no harness. Nothing here is real: the board is made up, and the terminals show what a
// harness wrote in one recorded task. The window says so in its top bar.

import type { BoardView } from "../bindings/BoardView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { MessageView } from "../bindings/MessageView";
import claudeUrl from "../terminal/replays/claude.bin?url";
import codexUrl from "../terminal/replays/codex.bin?url";
import piUrl from "../terminal/replays/pi.bin?url";
import { toBase64 } from "./bridge";
import type { Link, LinkState } from "./link";

const RECORDINGS: Record<string, string> = { "pane-chief": claudeUrl, "pane-w1": codexUrl, "pane-w2": piUrl };

/** So many minutes before the preview opened: when a made-up task came to its state, so its card tells an age. */
const minutesAgo = (minutes: number) => Date.now() - minutes * 60_000;

const BOARD: BoardView = {
  project: { slug: "pantry", name: "pantry", dir: "/Users/demo/projects/pantry", description: "the household app", paused: false },
  change: 1,
  unreadForYou: 1,
  members: [
    { name: "chief", role: "chief", harness: "claude", model: "opus", effort: null, modelName: null, args: [], paneId: "pane-chief", running: true, status: { state: "working", msg: "Reading board inbox" }, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, atRest: false, note: null, backupOf: null, tier: null, terminals: [{ task: null, paneId: "pane-chief", running: true, status: { state: "working", msg: "Reading board inbox" }, held: null }] },
    { name: "w1", role: "worker", harness: "codex", model: "gpt-5.6-luna", effort: null, modelName: null, args: [], paneId: "pane-w1", running: true, status: { state: "blocked", kind: "permission", msg: "approve Bash: npm test" }, unread: 1, held: "it waits for an answer in its terminal", stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, atRest: false, note: null, backupOf: null, tier: "complex", terminals: [{ task: "T-4", paneId: "pane-w1", running: true, status: { state: "blocked", kind: "permission", msg: "approve Bash: npm test" }, held: "it waits for an answer in its terminal" }] },
    { name: "w2", role: "worker", harness: "pi", model: "openai/gpt-5.6-luna", effort: null, modelName: null, args: [], paneId: "pane-w2", running: true, status: { state: "done" }, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, atRest: true, note: null, backupOf: null, tier: "standard", terminals: [{ task: "T-5", paneId: "pane-w2", running: true, status: { state: "done" }, held: null }] },
    { name: "w3", role: "worker", harness: "devin", model: null, effort: null, modelName: null, args: [], paneId: null, running: false, status: null, unread: 0, held: null, off: "ready", stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, atRest: true, note: null, backupOf: null, tier: "light", terminals: [] },
  ],
  tasks: [
    { id: "T-7", title: "Expiry reminders by email", brief: "Send at 08:00 in each household's own time zone, the day before an item expires.", state: "backlog", assignee: null, result: null, changedAtMs: minutesAgo(3 * 24 * 60 + 130), checked: null, routed: null },
    { id: "T-6", title: "Store each household's time zone", brief: "Add households.time_zone (an IANA name) and fill it at sign-up.", state: "queued", assignee: "w3", result: null, changedAtMs: minutesAgo(47), checked: null, routed: null },
    { id: "T-4", title: "Shopping list page: add, check off, clear done", brief: "The page beside the pantry page, against the list API.", state: "working", assignee: "w1", result: null, changedAtMs: minutesAgo(72), checked: null, routed: null },
    { id: "T-5", title: "Quantities with decimals round to whole numbers", brief: "Find where the page formats quantities and fix it.", state: "done", assignee: "w2", result: "Formatting keeps one decimal; 3 tests added.", changedAtMs: minutesAgo(9), checked: null, routed: null },
    { id: "T-2", title: "Shopping list API: add, check off, clear", brief: "", state: "finished", assignee: "w1", result: "64 tests pass.", changedAtMs: minutesAgo(26 * 60), checked: null, routed: null },
  ],
};
/** The made-up board, for a test to look at: its team holds each slot once. */
export const FIXTURE_BOARD = BOARD;

const AT = Date.UTC(2026, 11, 8, 9, 0);
const minute = (n: number) => AT + n * 60_000;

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

/** Whether the made-up project is paused: Close in the preview pauses it, Resume opens it. */
let paused = false;

class FixtureLink implements Link {
  private listeners = new Set<(event: HostEvent) => void>();
  private readonly connected: LinkState = { kind: "connected", hostVersion: "made up", since: 1 };
  private nextMessageSeq = LOG.length;
  state(): LinkState {
    return this.connected;
  }
  onState(): () => void {
    return () => undefined;
  }
  onEvent(listener: (event: HostEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
  async request(request: HostRequest): Promise<HostResponse> {
    switch (request.op) {
      case "paneAttach": {
        const url = RECORDINGS[request.pane_id];
        const bytes = url ? new Uint8Array(await (await fetch(url)).arrayBuffer()) : new Uint8Array();
        return {
          kind: "paneAttached",
          pane: { paneId: request.pane_id, alive: true, exitCode: null, cols: 120, rows: 40, seq: 1, rootStatus: null, subStatuses: [] },
          replay_base64: toBase64(bytes),
          replay_end_seq: 1,
          truncated: false,
          attach: 1,
          replay_chunked: false,
        };
      }
      case "board":
        switch (request.call.call) {
          case "projectList":
            return { kind: "board", reply: { reply: "projects", projects: [{ ...BOARD.project, paused }, { slug: "ledger", name: "ledger", dir: "/Users/demo/projects/ledger", description: null, paused: false }] } };
          case "show":
            return { kind: "board", reply: { reply: "board", board: { ...BOARD, project: { ...BOARD.project, paused } } } };
          // Close pauses the made-up project and Resume opens it again, as the host does.
          case "projectClose":
            paused = true;
            return { kind: "board", reply: { reply: "projectClosed", project: { ...BOARD.project, paused }, ended: BOARD.members.map((member) => member.name), all_ended: true } };
          case "projectResume":
            paused = false;
            return { kind: "board", reply: { reply: "projectResumed", project: { ...BOARD.project, paused }, started: BOARD.members.map((member) => member.name), not_started: [] } };
          case "inbox":
            return {
              kind: "board",
              reply: {
                reply: "inbox",
                brief: null,
                standing: null, more: 0, again: false,
                messages: [ASKED_YOU],
              },
            };
          // Every message, read or not, a page at a time, for a task's thread or the whole board; marks nothing read.
          case "logPage":
            return { kind: "board", reply: { reply: "logPage", ...fixtureLogPage(request.call) } };
          case "counselCopy": {
            const trimmed = request.call.body.trim();
            if (!trimmed) {
              return { kind: "error", code: "refused", message: "a copy to Counsel cannot be empty" };
            }
            const source = request.call.source?.trim().split(/\s+/).filter(Boolean).join(" ") ?? "";
            const body = source ? `[Copy shared by the user — ${source}]\n\n${trimmed}` : `[Copy shared by the user]\n\n${trimmed}`;
            const sent: MessageView = {
              id: `m-${++this.nextMessageSeq}`,
              from: "you",
              fromRole: null,
              to: request.call.to,
              taskId: null,
              kind: "note",
              body,
              replyTo: null,
              createdAtMs: Date.now(),
            };
            return { kind: "board", reply: { reply: "message", message: sent } };
          }
          default:
            return { kind: "error", code: "made-up", message: "this is a preview with made-up data: nothing is changed" };
        }
      default:
        return { kind: "ok" };
    }
  }
}

export function fixtureLink(): Link {
  return new FixtureLink();
}
