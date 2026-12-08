// The window's words for what the board says. Nothing here decides anything.

import type { BoardReply } from "../bindings/BoardReply";
import type { MemberView } from "../bindings/MemberView";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import type { TerminalView } from "../bindings/TerminalView";

/** The board's columns, in the order a task moves through them. */
export const COLUMNS: Array<{ state: TaskState; title: string }> = [
  { state: "backlog", title: "Backlog" },
  { state: "queued", title: "Queued" },
  { state: "working", title: "Working" },
  { state: "waiting", title: "Waiting" },
  { state: "done", title: "Done" },
  { state: "finished", title: "Finished" },
];

/**
 * The column a task is shown in. A lead's feature checked by the Chief is with the finished;
 * one sent back to its lead is with the work under way; one waiting in a line is with the
 * queued.
 */
export function columnOf(state: TaskState): TaskState {
  return state === "checked" || state === "cancelled" ? "finished" : state === "reopened" ? "working" : state === "lined" ? "queued" : state;
}

/** Whether a task is in its holder's hand: given to it, and not in line, finished, checked, cancelled or sent back. */
export function inHand(task: TaskView): boolean {
  return task.state !== "lined" && task.state !== "finished" && task.state !== "checked" && task.state !== "reopened" && task.state !== "cancelled";
}

/**
 * A task's state in the board's own words. A lead's feature is finished by its lead, and
 * checked by the Chief (or by the person, with no Chief) once it recorded what it verified.
 */
export function stateWords(task: TaskView, holder?: MemberView | null): string {
  switch (task.state) {
    case "checked":
      return task.checked?.by === "you" ? "Checked by you" : "Checked by Chief";
    case "reopened":
      return "Reopened";
    case "lined":
      // One given by role and tier while its slot has no member free waits in its line, nobody's
      // yet: for the one member the slot holds.
      return holder
        ? `In line for @${holder.name}`
        : task.routed
          ? task.routed.tier
            ? `In line for the ${task.routed.tier} ${task.routed.role}`
            : `In line for ${task.routed.role}`
          : "In line";
    case "finished":
      return holder?.role === "lead" ? "Finished by Lead" : "Finished";
    case "cancelled":
      return "Cancelled";
    default:
      return COLUMNS.find((column) => column.state === task.state)?.title ?? task.state;
  }
}

/** How a member's lamp is lit. `closed` is a member with no terminal. */
export type Lamp = "working" | "waiting" | "idle" | "unknown" | "out" | "closed";

/**
 * What a member is doing now, in a few words, and how its lamp is lit. `holdsTask` is whether
 * a worker has a task in hand: one that has none has no terminal, and wants none.
 */
export function memberNow(member: MemberView, holdsTask = true): { text: string; lamp: Lamp } {
  if (!member.running) {
    if (member.stopped) {
      return { text: "Stopped by you", lamp: "closed" };
    }
    return { text: member.role !== "chief" && member.role !== "lead" && member.role !== "counsel" && !holdsTask ? "Ready for a task" : "Terminal closed", lamp: "closed" };
  }
  const status = member.status;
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

/**
 * The two lines under a member whose terminal is not running: what it is, and what it waits
 * for. The board's own reason, when it gives one, is what it waits for: a member whose
 * terminal is gone in the middle of its task, or could not be started, is not started "when
 * there is something for it to read". `holdsTask` is whether a worker has a task in hand.
 */
export function notRunningWords(member: MemberView, holdsTask = true, paused = false): [string, string] {
  if (paused) {
    if (member.stopped) {
      return ["You stopped it.", "Resume the project first; a team member you stopped stays stopped."];
    }
    return ["Project is paused.", "Resume the project to start this terminal."];
  }
  if (member.stopped) {
    return ["You stopped it.", "It is not started for a message until you start it."];
  }
  if (member.role !== "chief" && member.role !== "lead" && !holdsTask) {
    // A worker's terminal is started for the task it holds: with no task it has none.
    return ["It holds no task.", member.held ?? "Its terminal is started when it is given one."];
  }
  return ["Its terminal is not running.", member.held ?? "It is started when there is something for it to read."];
}

/**
 * What is to be said beside "done" after a member was stopped or started: a start that
 * failed, a stop that could not end everything. Nothing when it went as asked.
 */
export function stoppedOrStartedBut(reply: BoardReply): string | null {
  if (reply.reply === "memberStarted" && reply.failed !== null) {
    return `it could not be started: ${reply.failed}`;
  }
  if (reply.reply === "memberStopped" && !reply.all_ended) {
    return "it is stopped, but not everything its terminal started is seen to be gone";
  }
  return null;
}

/** What accepting a task's result came to, said to the person. */
export function acceptedAs(task: string): string[] {
  return [`${task} is accepted: it is finished.`, "Nothing in the project's folder was changed by accepting it."];
}

/** The harnesses by the names their makers give them; one not listed is shown as it is given. */
const HARNESSES: Record<string, string> = { claude: "Claude Code", codex: "Codex", pi: "Pi", devin: "Devin", muse: "Muse Code", agy: "Antigravity" };

export function harnessName(harness: string, known?: ReadonlyArray<{ id: string; displayName?: string }>): string {
  const fromHost = known?.find((h) => h.id === harness)?.displayName;
  return fromHost || HARNESSES[harness] || harness;
}

/**
 * What a member runs on, as one line: its harness, its model as its list names it, and its
 * effort (as the host reads them, from the member's own arguments where those name them). For a
 * member changed while its terminal runs, that is what its next terminal is started on, and the
 * line says so.
 */
export function memberLine(member: MemberView): string {
  const runsOn = [harnessName(member.harness), member.modelName ?? member.model, member.effort].filter(Boolean).join(" · ");
  if (member.startedOn === null) {
    return runsOn;
  }
  return member.restartsAtRest ? `${runsOn}, as soon as its terminal is at rest` : `${runsOn}, from its next start`;
}

/**
 * What the terminal that runs now was started on, for a member changed since: what it
 * reports (working, idle) is that terminal's, not the next one's. Nothing otherwise.
 */
export function runsNow(member: MemberView): string | null {
  if (member.startedOn === null) {
    return null;
  }
  // The board says it as `harness`, `harness (model)` or `harness (model · effort)`.
  const [, harness = member.startedOn, model] = /^(\S+)(?: \((.*)\))?$/.exec(member.startedOn) ?? [];
  return `Its terminal runs ${[harnessName(harness), model].filter(Boolean).join(" · ")}`;
}

/**
 * The terminals of a member that takes tasks, one for each task it holds, oldest task first:
 * each has a card of its own in the dock. None for the Chief or a lead, whose one terminal is
 * the member's own.
 */
export function taskTerminals(member: MemberView): TerminalView[] {
  return member.terminals.filter((terminal) => terminal.task !== null);
}

/** A member as one of its task's terminals shows it: that terminal's pane, report and hold. */
export function asTerminal(member: MemberView, terminal: TerminalView): MemberView {
  return { ...member, paneId: terminal.paneId, running: terminal.running, status: terminal.status, held: terminal.held };
}

/** How a task's terminal is named: `@w1 · T-2`. */
export function terminalTitle(member: MemberView, task: string): string {
  return `@${member.name} · ${task}`;
}

/**
 * What a stop or a start came to, when the member's own line does not say it already: a start
 * that failed is the board's reason for the member from then on, and is said once.
 */
export function unsaid(problem: string | null, member: MemberView): string | null {
  return problem !== null && member.held !== null && problem.includes(member.held) ? null : problem;
}
