import type { BoardView } from "../bindings/BoardView";
import type { SeatView } from "../bindings/SeatView";
import type { TaskView } from "../bindings/TaskView";
import { Chip, Dot } from "./parts";
import { COLUMNS, seatLine, seatNow } from "./words";

/** The seats of a project, each with what its harness reports and what holds its messages. */
export function Staff({ board, shown, onShow }: { board: BoardView; shown: string | null; onShow: (seat: string) => void }) {
  return (
    <ul className="flex flex-col">
      {[...board.seats.filter((seat) => seat.role === "chief"), ...board.seats.filter((seat) => seat.role !== "chief")].map((seat) => (
        <SeatRow key={seat.name} seat={seat} holds={board.tasks.find((task) => task.assignee === seat.name && task.state !== "finished")} chosen={shown === seat.name} onShow={() => onShow(seat.name)} />
      ))}
      {board.seats.length === 0 ? <li className="px-3 py-2 text-sm text-muted">No seats yet. Add one with: cf4 seat add</li> : null}
    </ul>
  );
}

function SeatRow({ seat, holds, chosen, onShow }: { seat: SeatView; holds: TaskView | undefined; chosen: boolean; onShow: () => void }) {
  const now = seatNow(seat);
  return (
    <li>
      <button
        type="button"
        onClick={onShow}
        className={`flex w-full flex-col gap-1 border-l-2 px-3 py-2 text-left transition-colors hover:bg-panel ${chosen ? "border-brand bg-panel" : "border-transparent"}`}
      >
        <div className="flex items-center gap-2">
          <Dot tone={now.tone} pulse={seat.status?.state === "working"} />
          <span className="shrink-0 font-medium">{seat.role === "chief" ? "Chief of Staff" : seat.name}</span>
          <span className="min-w-0 truncate font-mono text-xs text-muted">{seatLine(seat)}</span>
          <span className="ml-auto flex shrink-0 items-center gap-1.5">
            {holds ? <Chip>{holds.id}</Chip> : null}
            {seat.unread > 0 ? <Chip tone="brand" title="Messages it has not read">{seat.unread} unread</Chip> : null}
          </span>
        </div>
        <div className="truncate pl-4 font-mono text-xs text-muted" title={now.text}>
          {now.text}
        </div>
        {seat.held ? (
          <div className="pl-4 text-xs text-warn" title="Why a message for this seat is being held back">
            held: {seat.held}
          </div>
        ) : null}
      </button>
    </li>
  );
}

/** The tasks of a project, one column for each state a task can be in. */
export function Columns({ board, onOpen }: { board: BoardView; onOpen: (task: TaskView) => void }) {
  return (
    <div className="grid min-h-0 flex-1 auto-cols-[minmax(190px,1fr)] grid-flow-col gap-3 overflow-x-auto p-3">
      {COLUMNS.map((column) => {
        const tasks = board.tasks.filter((task) => task.state === column.state);
        return (
          <section key={column.state} className="flex min-h-0 flex-col rounded-lg border border-line bg-raised">
            <header className="flex items-baseline gap-2 border-b border-line px-3 py-2">
              <span className="text-[11px] font-semibold uppercase tracking-wider text-soft">{column.title}</span>
              <span className="font-mono text-xs text-muted">{tasks.length}</span>
            </header>
            <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto p-2">
              {tasks.map((task) => (
                <TaskCard key={task.id} task={task} seat={board.seats.find((seat) => seat.name === task.assignee)} onOpen={() => onOpen(task)} />
              ))}
            </div>
          </section>
        );
      })}
    </div>
  );
}

/** The same tasks as one narrow list, state by state: the board beside the terminals. */
export function TaskList({ board, onOpen }: { board: BoardView; onOpen: (task: TaskView) => void }) {
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-3">
      {COLUMNS.map((column) => {
        const tasks = board.tasks.filter((task) => task.state === column.state);
        return (
          <section key={column.state}>
            <header className="mb-1.5 flex items-baseline gap-2">
              <span className="text-[11px] font-semibold uppercase tracking-wider text-soft">{column.title}</span>
              <span className="font-mono text-xs text-muted">{tasks.length}</span>
            </header>
            <div className="flex flex-col gap-1.5">
              {tasks.map((task) => (
                <TaskCard key={task.id} task={task} seat={board.seats.find((seat) => seat.name === task.assignee)} onOpen={() => onOpen(task)} />
              ))}
            </div>
          </section>
        );
      })}
    </div>
  );
}

function TaskCard({ task, seat, onOpen }: { task: TaskView; seat: SeatView | undefined; onOpen: () => void }) {
  return (
    <button
      type="button"
      onClick={onOpen}
      className="flex flex-col gap-1.5 rounded-md border border-line bg-panel px-3 py-2 text-left transition-colors hover:border-line-strong"
    >
      <div className="text-sm font-medium leading-snug">{task.title}</div>
      <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px] text-muted">
        <span>{task.id}</span>
        {seat ? <span>· {seat.name} · {seat.harness}</span> : <span>· nobody yet</span>}
      </div>
      {task.copy ? <div className="truncate font-mono text-[11px] text-muted">⑂ {task.copy.branch}</div> : null}
      {task.state === "done" ? <div className="text-xs text-good">Done: look at its changes</div> : null}
    </button>
  );
}
