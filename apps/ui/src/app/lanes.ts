// The board as rows and columns: a permanent top Chief lane (when the project has a Chief),
// plus a row for each lead and taking member, and a column for each task state.

import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";
import { asTerminal, columnOf, inHand, taskTerminals } from "./words";

/** A row's tasks, by the column they are in. */
export type Cells = Record<TaskState, TaskView[]>;

export interface Lane {
  member: MemberView;
  cells: Cells;
  /** Rows take turns in shade, so one is told from the next at a glance. */
  shade: "odd" | "even";
}

/**
 * The permanent top Chief lane (always shown when the project has a Chief, even when empty),
 * holding unassigned backlog tasks, empty-slot routed tasks, and departed-member tasks.
 * When a project has no Chief, this lane appears only while unassigned/departed tasks exist.
 */
export interface ChiefLane {
  member: MemberView | null;
  cells: Cells;
}

export interface Lanes {
  chief: ChiefLane | null;
  workers: Lane[];
}

const empty = (): Cells => ({ backlog: [], queued: [], lined: [], working: [], waiting: [], done: [], finished: [], checked: [], reopened: [], cancelled: [] });

export function lanesOf(board: BoardView): Lanes {
  const workers: Lane[] = board.members
    .filter((member) => member.role !== "chief")
    .map((member, at) => ({ member, cells: empty(), shade: at % 2 === 0 ? "odd" : "even" }));
  const byName = new Map(workers.map((lane) => [lane.member.name, lane]));
  const slotHolder = (role: MemberView["role"], tier: MemberView["tier"]) =>
    workers.find(
      (lane) =>
        lane.member.backupOf === null &&
        lane.member.role === role &&
        (role === "designer" || lane.member.tier === tier),
    );
  const others = empty();
  let any = false;
  for (const task of board.tasks) {
    const lane =
      task.assignee !== null
        ? byName.get(task.assignee)
        : task.routed !== null
          ? slotHolder(task.routed.role, task.routed.tier)
          : undefined;
    if (lane) {
      lane.cells[columnOf(task.state)].push(task);
    } else {
      others[columnOf(task.state)].push(task);
      any = true;
    }
  }
  const chief = board.members.find((member) => member.role === "chief") ?? null;
  return { chief: chief !== null || any ? { member: chief, cells: others } : null, workers };
}

/** How many cards a cell shows: more are one tile with their number, opened as a list. */
export const CELL_HOLDS = 3;

export type Cell = { kind: "cards"; tasks: TaskView[] } | { kind: "stack"; tasks: TaskView[] };

const numberOf = (task: TaskView): number => Number.parseInt(task.id.replace(/^\D+/, ""), 10) || 0;

export function cellOf(tasks: TaskView[]): Cell {
  if (tasks.length <= CELL_HOLDS) {
    return { kind: "cards", tasks };
  }
  return { kind: "stack", tasks: [...tasks].sort((a, b) => numberOf(b) - numberOf(a)) };
}

/** Whether a member has a task in hand: one that is on the board and not finished. */
export function holdsTask(board: BoardView, member: MemberView): boolean {
  return board.tasks.some((task) => task.assignee === member.name && inHand(task));
}

export type Mark = "working" | "waiting" | "attention" | "done";

/**
 * What a folded group says beside its name, so that nothing hides in a fold: members at work,
 * members that wait for the person in their terminal, members that need the person (an error, a
 * terminal that is gone in the middle of a task or could not be started), and tasks done.
 */
export function groupMarks(board: BoardView, lanes: Lane[]): Array<{ mark: Mark; text: string }> {
  let working = 0;
  let waiting = 0;
  let attention = 0;
  let done = 0;
  for (const { member, cells } of lanes) {
    const state = member.running ? member.status?.state : undefined;
    if (state === "working") {
      working += 1;
    } else if (state === "blocked") {
      waiting += 1;
    } else if (state === "error" || (!member.running && !member.stopped && member.held !== null && holdsTask(board, member))) {
      attention += 1;
    }
    done += cells.done.length;
  }
  const marks: Array<{ mark: Mark; text: string }> = [];
  if (working > 0) {
    marks.push({ mark: "working", text: `${working} working` });
  }
  if (waiting > 0) {
    marks.push({ mark: "waiting", text: `${waiting} waiting for you` });
  }
  if (attention > 0) {
    marks.push({ mark: "attention", text: `${attention} need${attention === 1 ? "s" : ""} you` });
  }
  if (done > 0) {
    marks.push({ mark: "done", text: `${done} done` });
  }
  return marks;
}

/** A terminal that waits for the person: its member as that terminal shows it, and its task. */
export interface InTerminal {
  member: MemberView;
  /** The task whose terminal it is, for a member that takes tasks; none for its one terminal. */
  task: string | null;
}

/**
 * What waits for the person, each kind apart: a harness's own question in a member's terminal
 * (its permission prompts, answered there), and what was written to them on the board. A
 * member that takes tasks may wait in each of its tasks' terminals.
 */
export function waitingForYou(board: BoardView): { inTerminal: InTerminal[]; unread: number; count: number } {
  const inTerminal = board.members
    .flatMap((member): InTerminal[] => {
      const terminals = taskTerminals(member);
      if (terminals.length === 0) {
        return [{ member, task: null }];
      }
      return terminals.map((terminal) => ({ member: asTerminal(member, terminal), task: terminal.task }));
    })
    .filter(({ member }) => member.running && member.status?.state === "blocked");
  return { inTerminal, unread: board.unreadForYou, count: inTerminal.length + board.unreadForYou };
}
