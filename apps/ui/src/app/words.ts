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

export type Tone = "good" | "warn" | "bad" | "brand" | "quiet";

/** What a seat is doing now, in a few words, and how loud to say it. */
export function seatNow(seat: SeatView): { text: string; tone: Tone } {
  if (!seat.running) {
    return { text: seat.stopped ? "stopped by you" : "not running", tone: "quiet" };
  }
  const status = seat.status;
  if (!status) {
    return { text: "reports nothing", tone: "warn" };
  }
  const said = status.msg ? `: ${status.msg}` : "";
  switch (status.state) {
    case "working":
      return { text: `working${said}`, tone: "brand" };
    case "blocked":
      return { text: `waits for you${said}`, tone: "warn" };
    case "error":
      return { text: `error${said}`, tone: "bad" };
    case "done":
      return { text: "turn ended", tone: "good" };
    case "idle":
      return { text: "idle", tone: "good" };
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
 * there is something for it to read".
 */
export function notRunningWords(seat: SeatView): [string, string] {
  if (seat.stopped) {
    return ["You stopped it.", "It is not started for a message until you start it."];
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
      const lines = [`${task} is merged into the project (${outcome.merged_commit.slice(0, 10)}).`];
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

/** A seat as one line: who it is and what it runs. */
export function seatLine(seat: SeatView): string {
  return [seat.harness, seat.model].filter(Boolean).join(" · ");
}
