import { useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { SeatView } from "../bindings/SeatView";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { useStopStart } from "./hooks";
import { type Cells, type ChiefLane, cellOf, groupMarks, holdsTask, type Lane, lanesOf, waitingForYou } from "./lanes";
import { keep, kept } from "./layout";
import { Icon, ICONS, IconButton, Lamp, Problem } from "./parts";
import { COLUMNS, runsNow, seatLine, seatNow, unsaid } from "./words";

/** What the board lets the person do from it. */
export interface BoardActions {
  /** The terminals shown in the dock now, by their seats' names. */
  shown: string[];
  onShowTerminal: (seat: string) => void;
  onHideTerminal: (seat: string) => void;
  onOpenTask: (task: TaskView) => void;
  onOpenStack: (title: string, tasks: TaskView[]) => void;
  onInbox: () => void;
  onChanged: () => void;
}

/** The board: what waits for the person, then every task, a row for each seat. */
export function BoardPage({ bridge, board, actions }: { bridge: Bridge; board: BoardView; actions: BoardActions }) {
  return (
    <>
      {board.project.paused ? <Paused bridge={bridge} board={board} onChanged={actions.onChanged} /> : null}
      <ForYou board={board} actions={actions} />
      {board.seats.length === 0 ? (
        <p className="board-empty">No seats yet. Add them in Project settings.</p>
      ) : (
        <Kanban bridge={bridge} board={board} actions={actions} />
      )}
    </>
  );
}

/**
 * A paused project: the host opens every project paused, and a closed one is paused, so
 * that no seat is started until the person says so. One Resume brings back the Chief and
 * each worker with unfinished work; a seat the person stopped stays stopped. What came of
 * it for a seat that was not started is said here.
 */
export function Paused({ bridge, board, onChanged }: { bridge: Bridge; board: BoardView; onChanged: () => void }) {
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const resume = async () => {
    setBusy(true);
    setProblem(null);
    const answer = await ask(bridge, board.project.slug, { call: "projectResume" });
    setBusy(false);
    if (!answer.ok) {
      setProblem(answer.why);
    } else if (answer.reply.reply === "projectResumed" && answer.reply.not_started.length > 0) {
      setProblem(`Not started: ${answer.reply.not_started.map((one) => `@${one.seat} (${one.why})`).join("; ")}`);
    }
    onChanged();
  };
  return (
    <section className="paused" aria-label="Paused">
      <div className="paused-line">
        <h2 className="paused-name">Paused</h2>
        <span className="paused-words">No seat is started until you resume this project. A seat you stopped stays stopped.</span>
        <button type="button" className="primary-button" disabled={busy} onClick={resume}>
          {busy ? "Resuming…" : "Resume"}
        </button>
      </div>
      {problem ? <Problem>{problem}</Problem> : null}
    </section>
  );
}

/** What waits for the person: what was written to them, and each seat that waits in its terminal. */
export function ForYou({ board, actions }: { board: BoardView; actions: Pick<BoardActions, "onShowTerminal" | "onInbox"> }) {
  const waits = waitingForYou(board);
  return (
    <section className="foryou" aria-label="For you">
      <div className="foryou-head">
        <h2 className="foryou-name">For you</h2>
        <span className="foryou-status">{waits.count === 0 ? "Nothing waiting" : `${waits.count} waiting`}</span>
      </div>
      {waits.count > 0 ? (
        <ul className="strips">
          {waits.inTerminal.map((seat) => (
            <li key={seat.name} className="strip" data-kind="terminal">
              <div className="strip-line">
                <span className="strip-number">{seat.role === "chief" ? "Chief" : (board.tasks.find((task) => task.assignee === seat.name && task.state !== "finished")?.id ?? "Seat")}</span>
                <span className="strip-title">
                  {seat.role === "chief" ? "The Chief of Staff" : `@${seat.name}`} waits for you in its terminal{seat.status?.msg ? `: ${seat.status.msg}` : "."}
                </span>
                <span className="strip-route">answer it there</span>
              </div>
              <div className="strip-actions">
                <button type="button" className="quiet-button" onClick={() => actions.onShowTerminal(seat.name)}>
                  Show terminal
                </button>
              </div>
            </li>
          ))}
          {waits.unread > 0 ? (
            <li className="strip" data-kind="question">
              <div className="strip-line">
                <span className="strip-number">{waits.unread}</span>
                <span className="strip-title">
                  {waits.unread === 1 ? "One message was" : `${waits.unread} messages were`} written to you on the board.
                </span>
                <span className="strip-route">in the inbox</span>
              </div>
              <div className="strip-actions">
                <button type="button" className="quiet-button" onClick={actions.onInbox}>
                  Read {waits.unread === 1 ? "it" : "them"}
                </button>
              </div>
            </li>
          ) : null}
        </ul>
      ) : null}
    </section>
  );
}

const groupKey = (project: string) => `board.groups.${project}`;

function Kanban({ bridge, board, actions }: { bridge: Bridge; board: BoardView; actions: BoardActions }) {
  const lanes = lanesOf(board);
  // Whether the workers' group is folded, kept for the project in this browser. Open at
  // first: the workers are this board's one group, and folded it would show no work at all.
  const [folded, setFolded] = useState(() => kept(groupKey(board.project.slug)) === "folded");
  const fold = () => {
    setFolded((was) => {
      keep(groupKey(board.project.slug), was ? "open" : "folded");
      return !was;
    });
  };
  const marks = folded ? groupMarks(board, lanes.workers) : [];
  return (
    <table className="kanban">
      <thead>
        <tr>
          <th className="kanban-staff" scope="col">
            Staff
          </th>
          {COLUMNS.map((column) => (
            <th key={column.state} scope="col" data-state={column.state}>
              {column.title}
            </th>
          ))}
        </tr>
      </thead>
      {lanes.chief ? (
        <tbody>
          <ChiefRow lane={lanes.chief} actions={actions} />
        </tbody>
      ) : null}
      {lanes.workers.length > 0 ? (
        <tbody className="role-group">
          <tr className="group-head">
            <th colSpan={COLUMNS.length + 1} scope="rowgroup">
              <div className="group-line">
                <button type="button" className="fold-group" aria-expanded={!folded} onClick={fold}>
                  <Icon paths={ICONS.fold} />
                  <span className="group-name">Workers</span>
                  <span className="group-count">
                    {lanes.workers.length} {lanes.workers.length === 1 ? "member" : "members"}
                  </span>
                </button>
                {marks.length > 0 ? (
                  <ul className="group-marks">
                    {marks.map((one) => (
                      <li key={one.mark} className="group-mark" data-mark={one.mark}>
                        {one.text}
                      </li>
                    ))}
                  </ul>
                ) : null}
              </div>
            </th>
          </tr>
          {folded ? null : lanes.workers.map((lane) => <WorkerRow key={lane.seat.name} bridge={bridge} board={board} lane={lane} actions={actions} />)}
        </tbody>
      ) : null}
    </table>
  );
}

/** The row of what no worker holds: there only while a task is on it. */
function ChiefRow({ lane, actions }: { lane: ChiefLane; actions: BoardActions }) {
  return (
    <tr data-role="chief">
      <th className="row-head" scope="row">
        <div className="row-title">
          {lane.seat ? <Lamp state={seatNow(lane.seat).lamp} /> : null}
          <span className="row-name">{lane.seat ? "Chief of Staff" : "Nobody yet"}</span>
        </div>
        <span className="row-meta">not given to a worker yet</span>
      </th>
      <CellsOf cells={lane.cells} who="nobody yet" actions={actions} />
    </tr>
  );
}

function WorkerRow({ bridge, board, lane, actions }: { bridge: Bridge; board: BoardView; lane: Lane; actions: BoardActions }) {
  const { seat } = lane;
  const inHand = holdsTask(board, seat);
  const now = seatNow(seat, inHand);
  const { problem, busy, stopOrStart } = useStopStart(bridge, board.project.slug, seat.name, actions.onChanged);
  const isShown = actions.shown.includes(seat.name);
  // Started from its row when it has somewhere to work and no terminal: after the person
  // stopped it, or when its terminal is gone in the middle of its task.
  const startable = !seat.running && (seat.stopped || inHand);
  return (
    <tr data-shade={lane.shade} data-role="worker" data-seat={seat.name}>
      <th className="row-head" scope="row">
        <div className="row-title">
          <Lamp state={now.lamp} />
          <span className="row-name">@{seat.name}</span>
          {seat.unread > 0 ? (
            <span className="row-unread" title="Messages it has not read">
              {seat.unread} unread
            </span>
          ) : null}
        </div>
        <span className="row-meta">
          <span className="meta-role">worker</span> · {seatLine(seat)}
        </span>
        {runsNow(seat) ? <span className="row-runs">{runsNow(seat)}</span> : null}
        <span className="row-status" data-state={now.lamp}>
          {now.text}
        </span>
        <SeatHeld seat={seat} />
        <SeatNote seat={seat} />
        {unsaid(problem, seat) ? <span className="row-refused">{unsaid(problem, seat)}</span> : null}
        <div className="row-tools">
          {isShown ? (
            <IconButton paths={ICONS.hide} tip="Hide terminal" label={`Hide @${seat.name}'s terminal`} onClick={() => actions.onHideTerminal(seat.name)} />
          ) : (
            <IconButton paths={ICONS.show} tip="Show terminal" label={`Show @${seat.name}'s terminal`} onClick={() => actions.onShowTerminal(seat.name)} />
          )}
          {startable ? (
            <button type="button" className="quiet-button" disabled={busy} onClick={() => void stopOrStart("seatStart")}>
              Start
            </button>
          ) : null}
        </div>
      </th>
      <CellsOf cells={lane.cells} who={`@${seat.name}`} actions={actions} />
    </tr>
  );
}

/**
 * Why a seat is not getting on. For a running seat it is a message held back; for one with
 * no terminal it is the board's own sentence, which says what to do.
 */
export function SeatHeld({ seat }: { seat: SeatView }) {
  if (!seat.held) {
    return null;
  }
  return <span className="row-held">{seat.running ? `Held: ${seat.held}` : seat.held}</span>;
}

/**
 * What the board says of a seat beside its state: what was done about what an earlier
 * terminal of its left running, that it began a new conversation, and the like. As the
 * board wrote it.
 */
export function SeatNote({ seat }: { seat: SeatView }) {
  if (!seat.note) {
    return null;
  }
  return (
    <span className="row-note" role="note">
      {seat.note}
    </span>
  );
}

function CellsOf({ cells, who, actions }: { cells: Cells; who: string; actions: BoardActions }) {
  return (
    <>
      {COLUMNS.map((column) => {
        const cell = cellOf(cells[column.state]);
        return (
          <td key={column.state} data-state={column.state}>
            {cell.kind === "stack" ? (
              <button type="button" className="stack" onClick={() => actions.onOpenStack(`${column.title} · ${who}`, cell.tasks)}>
                <Icon paths={ICONS.stack} />
                <span className="stack-count">{cell.tasks.length}</span>
                <span className="visually-hidden">tasks: open the list</span>
              </button>
            ) : cell.tasks.length > 0 ? (
              <ul className="cards">
                {cell.tasks.map((task) => (
                  <li key={task.id}>
                    <TaskCard task={task} onOpen={() => actions.onOpenTask(task)} />
                  </li>
                ))}
              </ul>
            ) : null}
          </td>
        );
      })}
    </>
  );
}

/** A task on the board: its number in the colour of its state, and its result when it has one. */
export function TaskCard({ task, onOpen }: { task: TaskView; onOpen: () => void }) {
  const route = task.copy ? task.copy.branch : task.assignee ? null : "nobody yet";
  return (
    <button type="button" className="card" data-state={task.state} onClick={onOpen}>
      <span className="card-number">{task.id}</span>
      <span className="card-title">{task.title}</span>
      {route ? <span className="card-route">{route}</span> : null}
      {task.state === "done" ? <span className="card-result">{task.result ?? "Done"}</span> : null}
      {task.state === "finished" && task.copy ? (
        <span className="card-result" data-tone="kept">
          Its copy is kept
        </span>
      ) : null}
    </button>
  );
}
