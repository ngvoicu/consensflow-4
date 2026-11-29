// The board as rows and columns: a row for each seat, a column for each state a task can be
// in. Nothing here decides anything: it places what the board says.

import type { BoardView } from "../bindings/BoardView";
import type { SeatView } from "../bindings/SeatView";
import type { TaskState } from "../bindings/TaskState";
import type { TaskView } from "../bindings/TaskView";

/** A row's tasks, by the column they are in. */
export type Cells = Record<TaskState, TaskView[]>;

export interface Lane {
  seat: SeatView;
  cells: Cells;
  /** Rows take turns in shade, so one is told from the next at a glance. */
  shade: "odd" | "even";
}

/**
 * The row of what no worker holds: a task not yet given to anyone, which the Chief asked
 * for, and a task whose seat is no longer on the board. `seat` is the Chief, when the
 * project has one.
 */
export interface ChiefLane {
  seat: SeatView | null;
  cells: Cells;
}

export interface Lanes {
  /** Only while a task is on it: the Chief itself is in its terminal's card. */
  chief: ChiefLane | null;
  workers: Lane[];
}

const empty = (): Cells => ({ backlog: [], queued: [], working: [], waiting: [], done: [], finished: [] });

export function lanesOf(board: BoardView): Lanes {
  const workers: Lane[] = board.seats
    .filter((seat) => seat.role !== "chief")
    .map((seat, at) => ({ seat, cells: empty(), shade: at % 2 === 0 ? "odd" : "even" }));
  const byName = new Map(workers.map((lane) => [lane.seat.name, lane]));
  const others = empty();
  let any = false;
  for (const task of board.tasks) {
    const lane = task.assignee === null ? undefined : byName.get(task.assignee);
    if (lane) {
      lane.cells[task.state].push(task);
    } else {
      others[task.state].push(task);
      any = true;
    }
  }
  const chief = board.seats.find((seat) => seat.role === "chief") ?? null;
  return { chief: any ? { seat: chief, cells: others } : null, workers };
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

/** Whether a seat has a task in hand: one that is on the board and not finished. */
export function holdsTask(board: BoardView, seat: SeatView): boolean {
  return board.tasks.some((task) => task.assignee === seat.name && task.state !== "finished");
}

export type Mark = "working" | "waiting" | "attention" | "done";

/**
 * What a folded group says beside its name, so that nothing hides in a fold: seats at work,
 * seats that wait for the person in their terminal, seats that need the person (an error, a
 * terminal that is gone in the middle of a task or could not be started), and tasks done.
 */
export function groupMarks(board: BoardView, lanes: Lane[]): Array<{ mark: Mark; text: string }> {
  let working = 0;
  let waiting = 0;
  let attention = 0;
  let done = 0;
  for (const { seat, cells } of lanes) {
    const state = seat.running ? seat.status?.state : undefined;
    if (state === "working") {
      working += 1;
    } else if (state === "blocked") {
      waiting += 1;
    } else if (state === "error" || (!seat.running && !seat.stopped && seat.held !== null && holdsTask(board, seat))) {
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

/** What waits for the person: seats that wait in their terminals, and what was written to them. */
export function waitingForYou(board: BoardView): { inTerminal: SeatView[]; unread: number; count: number } {
  const inTerminal = board.seats.filter((seat) => seat.running && seat.status?.state === "blocked");
  return { inTerminal, unread: board.unreadForYou, count: inTerminal.length + board.unreadForYou };
}
