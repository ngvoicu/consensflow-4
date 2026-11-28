// The window's words for what the board says. Nothing here decides anything.

import type { AcceptOutcome } from "../bindings/AcceptOutcome";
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

/** What accepting a task came to, said to the person. */
export function acceptedAs(task: string, outcome: AcceptOutcome, copy: RemoveOutcome | null): string[] {
  switch (outcome.status) {
    case "merged": {
      const lines = [`${task} is merged into the project (${outcome.merged_commit.slice(0, 10)}).`];
      if (copy?.reason === "removed") {
        lines.push("Its copy is removed.");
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
