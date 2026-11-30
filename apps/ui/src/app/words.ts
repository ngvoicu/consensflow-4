// The window's words for what the board says. Nothing here decides anything.

import type { AcceptOutcome } from "../bindings/AcceptOutcome";
import type { BoardReply } from "../bindings/BoardReply";
import type { RemoveOutcome } from "../bindings/RemoveOutcome";
import type { SeatView } from "../bindings/SeatView";
import type { TaskState } from "../bindings/TaskState";

/** The board's columns, in the order a task moves through them. */
export const COLUMNS: Array<{ state: TaskState; title: string }> = [
  { state: "backlog", title: "Backlog" },
  { state: "queued", title: "Queued" },
  { state: "working", title: "Working" },
  { state: "waiting", title: "Waiting" },
  { state: "done", title: "Done" },
  { state: "finished", title: "Finished" },
];

/** How a seat's lamp is lit. `closed` is a seat with no terminal. */
export type Lamp = "working" | "waiting" | "idle" | "unknown" | "out" | "closed";

/**
 * What a seat is doing now, in a few words, and how its lamp is lit. `holdsTask` is whether
 * a worker has a task in hand: one that has none has no terminal, and wants none.
 */
export function seatNow(seat: SeatView, holdsTask = true): { text: string; lamp: Lamp } {
  if (!seat.running) {
    if (seat.stopped) {
      return { text: "Stopped by you", lamp: "closed" };
    }
    return { text: seat.role === "worker" && !holdsTask ? "Ready for a task" : "Terminal closed", lamp: "closed" };
  }
  const status = seat.status;
  if (!status) {
    return { text: "Reports nothing", lamp: "unknown" };
  }
  const said = status.msg ? `: ${status.msg}` : "";
  switch (status.state) {
    case "working":
      return { text: `Working${said}`, lamp: "working" };
    case "blocked":
      return { text: `Waiting for you${said}`, lamp: "waiting" };
    case "error":
      return { text: `Error${said}`, lamp: "out" };
    case "done":
      return { text: "Turn ended", lamp: "idle" };
    case "idle":
      return { text: "Idle", lamp: "idle" };
  }
}

/** The task's branch, when it is still there after its copy went, and why. */
const branchLeft = (why: string | null): string[] => (why ? [`Its branch is left: ${why}.`] : []);

/** The task's branch, when it was still there after its copy had gone and is deleted now. */
const branchDeleted = (branch: string | null): string[] =>
  branch ? [`Its branch ${branch}, which holds nothing the project lacks, is deleted.`] : [];

/** What asking for a task's copy to be removed came to, when the copy is no longer listed. */
export function copyGoneAs(task: string, outcome: Exclude<RemoveOutcome, { reason: "kept" }>): string[] {
  switch (outcome.reason) {
    case "removed":
      return [`${task}'s copy is removed.`, ...branchLeft(outcome.branch_left)];
    case "notThere":
      return [
        `${task}'s copy is no longer there: nothing is at its folder and git has no checkout at it. The board no longer lists it.`,
        ...branchDeleted(outcome.branch_deleted),
        ...branchLeft(outcome.branch_left),
      ];
  }
}

/**
 * The two lines under a seat whose terminal is not running: what it is, and what it waits
 * for. The board's own reason, when it gives one, is what it waits for: a seat whose
 * terminal is gone in the middle of its task, or could not be started, is not started "when
 * there is something for it to read". `holdsTask` is whether a worker has a task in hand.
 */
export function notRunningWords(seat: SeatView, holdsTask = true): [string, string] {
  if (seat.stopped) {
    return ["You stopped it.", "It is not started for a message until you start it."];
  }
  if (seat.role === "worker" && !holdsTask) {
    // A worker works in the copy of the task it holds: with no task it has nowhere to be.
    return ["It holds no task.", seat.held ?? "Its terminal is started when it is given one."];
  }
  return ["Its terminal is not running.", seat.held ?? "It is started when there is something for it to read."];
}

/**
 * What is to be said beside "done" after a seat was stopped or started: a start that
 * failed, a stop that could not end everything. Nothing when it went as asked.
 */
export function stoppedOrStartedBut(reply: BoardReply): string | null {
  if (reply.reply === "seatStarted" && reply.failed !== null) {
    return `it could not be started: ${reply.failed}`;
  }
  if (reply.reply === "seatStopped" && !reply.all_ended) {
    return "it is stopped, but not everything its terminal started is seen to be gone";
  }
  return null;
}

/** What accepting a task came to, said to the person. */
export function acceptedAs(task: string, outcome: AcceptOutcome, copy: RemoveOutcome | null): string[] {
  switch (outcome.status) {
    case "merged": {
      // Said as what happened: with nothing to land, no merge was made.
      const lines = [
        outcome.nothing_landed
          ? `${task} is accepted. Its work changes nothing in the project, so no commit was made in the project (it is at ${outcome.merged_commit.slice(0, 10)}).`
          : `${task} is merged into the project (${outcome.merged_commit.slice(0, 10)}).`,
      ];
      if (copy?.reason === "removed") {
        lines.push("Its copy is removed.", ...branchLeft(copy.branch_left));
      } else if (copy?.reason === "notThere") {
        lines.push("Its copy was no longer there.", ...branchDeleted(copy.branch_deleted), ...branchLeft(copy.branch_left));
      } else if (copy?.reason === "kept") {
        lines.push(`Its copy is kept: ${copy.explanation}.`);
        lines.push(...copy.blocking_paths.map((path) => `  ${path}`));
      }
      return lines;
    }
    case "conflict":
      return [
        `${task} was not merged: it conflicts with the project in ${outcome.conflicting_paths.join(", ")}.`,
        "Nothing in the project was changed. Send it back to have it fixed.",
      ];
    case "blockedByMainFiles":
    case "carriedPathsCommitted":
      return [`${task} was not merged: ${outcome.message}.`, "Nothing in the project was changed."];
    case "headMoved":
      return [`${task} was not merged: the project changed while it was being merged.`, "Nothing in the project was changed; try again."];
  }
}

/** The harnesses by the names their makers give them; one not listed is shown as it is given. */
const HARNESSES: Record<string, string> = { claude: "Claude Code", codex: "Codex", pi: "Pi", devin: "Devin", muse: "Muse Code" };

export function harnessName(harness: string): string {
  return HARNESSES[harness] ?? harness;
}

/**
 * What a seat runs on, as one line: its harness and its model. For a seat changed while its
 * terminal runs, that is what its next terminal is started on, and the line says so.
 */
export function seatLine(seat: SeatView): string {
  const runsOn = [harnessName(seat.harness), seat.model].filter(Boolean).join(" · ");
  return seat.startedOn === null ? runsOn : `${runsOn}, from its next start`;
}

/**
 * What the terminal that runs now was started on, for a seat changed since: what it
 * reports (working, idle) is that terminal's, not the next one's. Nothing otherwise.
 */
export function runsNow(seat: SeatView): string | null {
  if (seat.startedOn === null) {
    return null;
  }
  // The board says it as `harness` or `harness (model)`.
  const [, harness = seat.startedOn, model] = /^(\S+)(?: \((.*)\))?$/.exec(seat.startedOn) ?? [];
  return `Its terminal runs ${[harnessName(harness), model].filter(Boolean).join(" · ")}`;
}

/**
 * What a stop or a start came to, when the seat's own line does not say it already: a start
 * that failed is the board's reason for the seat from then on, and is said once.
 */
export function unsaid(problem: string | null, seat: SeatView): string | null {
  return problem !== null && seat.held !== null && problem.includes(seat.held) ? null : problem;
}
