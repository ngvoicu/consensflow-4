import { useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { useStopStart } from "./hooks";
import { type Cells, type ChiefLane, cellOf, type GroupRole, groupMarks, holdsTask, type Lane, laneGroupsOf, lanesOf, waitingForYou } from "./lanes";
import { keep, kept } from "./layout";
import { Icon, ICONS, IconButton, Lamp, Problem } from "./parts";
import { asTerminal, COLUMNS, inHand, runsNow, memberLine, memberNow, stateWords, taskTerminals, terminalTitle, unsaid } from "./words";
import { roleName, takesTasks } from "./projectForms";

/** What the board lets the person do from it. */
export interface BoardActions {
  /** The terminals shown in the dock now, by their members' names. */
  shown: string[];
  /** Brings a member's terminal into view: its task's, when a task is named. */
  onShowTerminal: (member: string, task?: string | null) => void;
  onHideTerminal: (member: string) => void;
  onOpenTask: (task: TaskView) => void;
  onOpenStack: (title: string, tasks: TaskView[]) => void;
  onInbox: () => void;
  onChanged: () => void;
}

/** The board: what waits for the person, then every task, a row for each member. */
export function BoardPage({ bridge, board, actions }: { bridge: Bridge; board: BoardView; actions: BoardActions }) {
  return (
    <>
      {board.project.paused ? <Paused bridge={bridge} board={board} onChanged={actions.onChanged} /> : null}
      <ForYou board={board} actions={actions} />
      {board.members.length === 0 ? (
        <p className="board-empty">No team yet. Add team members in Project settings.</p>
      ) : (
        <Kanban bridge={bridge} board={board} actions={actions} />
      )}
    </>
  );
}

/**
 * A paused project: the host opens every project paused, and a closed one is paused, so
 * that no member is started until the person says so. One Resume brings back the Chief and
 * each worker with unfinished work; a member the person stopped stays stopped. What came of
 * it for a member that was not started is said here.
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
      setProblem(`Not started: ${answer.reply.not_started.map((one) => `@${one.member} (${one.why})`).join("; ")}`);
    }
    onChanged();
  };
  return (
    <section className="paused" aria-label="Paused">
      <div className="paused-line">
        <h2 className="paused-name">Paused</h2>
        <span className="paused-words">No team member is started until you resume this project. A team member you stopped stays stopped.</span>
        <button type="button" className="primary-button" disabled={busy} onClick={resume}>
          {busy ? "Resuming…" : "Resume"}
        </button>
      </div>
      {problem ? <Problem>{problem}</Problem> : null}
    </section>
  );
}

/** What waits for the person: what was written to them, and each member that waits in its terminal. */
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
          {waits.inTerminal.map(({ member, task }) => (
            <li key={`${member.name} ${task ?? ""}`} className="strip" data-kind="terminal">
              <div className="strip-line">
                <span className="strip-number">{member.role === "chief" ? "Chief" : (task ?? board.tasks.find((one) => one.assignee === member.name && inHand(one))?.id ?? "Team member")}</span>
                <span className="strip-title">
                  {member.role === "chief" ? "The Chief of Staff" : task !== null ? terminalTitle(member, task) : `@${member.name}`} waits for you in its terminal{member.status?.msg ? `: ${member.status.msg}` : "."}
                </span>
                <span className="strip-route">answer it there</span>
              </div>
              <div className="strip-actions">
                <button type="button" className="quiet-button" onClick={() => actions.onShowTerminal(member.name, task)}>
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

/** Reads per-role folded groups for a project (`"folded"` legacy sentinel folds all groups). */
function readFoldedGroups(project: string, roles: readonly GroupRole[]): Set<GroupRole> {
  const raw = kept(groupKey(project));
  if (!raw || raw === "open") {
    return new Set();
  }
  if (raw === "folded") {
    return new Set(roles);
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (Array.isArray(parsed)) {
      return new Set(parsed.filter((item): item is GroupRole => typeof item === "string" && roles.includes(item as GroupRole)));
    }
  } catch {
    // Corrupt value: start with all groups open.
  }
  return new Set();
}

function Kanban({ bridge, board, actions }: { bridge: Bridge; board: BoardView; actions: BoardActions }) {
  const lanes = lanesOf(board);
  const groups = laneGroupsOf(lanes.workers);
  const roleKeys = groups.map((group) => group.role);
  // Folded role groups kept per project in this browser. Open at first so work stays in view;
  // each role band folds independently and shows live state marks when folded (CF3 style).
  const [folded, setFolded] = useState<Set<GroupRole>>(() => readFoldedGroups(board.project.slug, roleKeys));
  const toggleGroup = (role: GroupRole) => {
    setFolded((was) => {
      const next = new Set(was);
      if (next.has(role)) {
        next.delete(role);
      } else {
        next.add(role);
      }
      keep(groupKey(board.project.slug), JSON.stringify([...next]));
      return next;
    });
  };
  return (
    <table className="kanban">
      <thead>
        <tr>
          <th className="kanban-staff" scope="col">
            Team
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
      {groups.map((group) => {
        const isFolded = folded.has(group.role);
        const marks = isFolded ? groupMarks(board, group.lanes) : [];
        const count = group.lanes.length;
        return (
          <tbody key={group.role} className="role-group" data-group={group.role} data-open={String(!isFolded)}>
            <tr className="group-head">
              <th colSpan={COLUMNS.length + 1} scope="rowgroup">
                <div className="group-line">
                  <button type="button" className="fold-group" aria-expanded={!isFolded} onClick={() => toggleGroup(group.role)}>
                    <Icon paths={ICONS.fold} />
                    <span className="group-dot" aria-hidden="true" />
                    <span className="group-name">{group.label}</span>
                    <span className="group-count">
                      {count} {count === 1 ? "member" : "members"}
                    </span>
                  </button>
                  {marks.length > 0 ? (
                    <ul className="group-marks" aria-label={`In ${group.label}`}>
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
            {isFolded
              ? null
              : group.lanes.map((lane, idx) => (
                  <WorkerRow
                    key={lane.member.name}
                    bridge={bridge}
                    board={board}
                    lane={lane}
                    leadIndex={group.role === "lead" ? idx : undefined}
                    actions={actions}
                  />
                ))}
          </tbody>
        );
      })}
    </table>
  );
}

/** Permanent top Chief lane when a Chief is staffed (or unassigned/departed tasks when no Chief exists). */
function ChiefRow({ lane, actions }: { lane: ChiefLane; actions: BoardActions }) {
  return (
    <tr className="chief-lane" data-role="chief">
      <th className="row-head" scope="row">
        <div className="row-title">
          {lane.member ? <Lamp state={memberNow(lane.member).lamp} /> : null}
          <span className="row-name">{lane.member ? "Chief of Staff" : "Nobody yet"}</span>
        </div>
        <span className="row-meta">{lane.member ? "unassigned backlog & departed tasks" : "not given to a worker yet"}</span>
      </th>
      <CellsOf cells={lane.cells} who={lane.member ? "Chief of Staff" : "nobody yet"} actions={actions} />
    </tr>
  );
}

function WorkerRow({
  bridge,
  board,
  lane,
  leadIndex,
  actions,
}: {
  bridge: Bridge;
  board: BoardView;
  lane: Lane;
  leadIndex?: number | undefined;
  actions: BoardActions;
}) {
  const { member } = lane;
  const inHand = holdsTask(board, member);
  const now = memberNow(member, inHand);
  const { problem, busy, stopOrStart } = useStopStart(bridge, board.project.slug, member.name, actions.onChanged);
  const isShown = actions.shown.includes(member.name);
  // Started from its row when the project is active and it has somewhere to work with no terminal.
  // While the project is paused, no member is individually startable — resume the project instead.
  const coordinates = !takesTasks(member.role);
  const startable =
    !board.project.paused && !member.running && (coordinates ? member.stopped || member.held !== null : member.stopped || inHand);
  const isBackup = member.backupOf !== null;
  const label = roleName(member.role);
  return (
    <tr
      data-shade={lane.shade}
      data-role={member.role}
      data-member={member.name}
      data-lead-index={leadIndex}
      data-backup={isBackup ? "true" : undefined}
    >
      <th className="row-head" scope="row">
        <div className="row-title">
          <Lamp state={now.lamp} />
          {isBackup ? <span className="team-kind">backup</span> : null}
          <span className="row-name">@{member.name}</span>
          {member.unread > 0 ? (
            <span className="row-unread" title="Messages it has not read">
              {member.unread} unread
            </span>
          ) : null}
        </div>
        <span className="row-meta">
          {isBackup ? (
            <>
              backup of @{member.backupOf} (
              {member.tier ? (
                <>
                  <span className="meta-tier" data-tier={member.tier}>
                    {member.tier}
                  </span>{" "}
                </>
              ) : null}
              <span className="meta-role">{label}</span>)
            </>
          ) : member.tier ? (
            <>
              <span className="meta-tier" data-tier={member.tier}>
                {member.tier}
              </span>{" "}
              <span className="meta-role">{label}</span>
            </>
          ) : (
            <span className="meta-role">{label}</span>
          )}{" "}
          · {memberLine(member)}
        </span>
        {runsNow(member) ? <span className="row-runs">{runsNow(member)}</span> : null}
        <span className="row-status" data-state={now.lamp}>
          {now.text}
        </span>
        <MemberHeld member={member} />
        <MemberNote member={member} />
        <MemberTerminals member={member} onShow={(task) => actions.onShowTerminal(member.name, task)} />
        {unsaid(problem, member) ? <span className="row-refused">{unsaid(problem, member)}</span> : null}
        <div className="row-tools">
          {isShown ? (
            <IconButton paths={ICONS.hide} tip="Hide terminal" label={`Hide @${member.name}'s terminal`} onClick={() => actions.onHideTerminal(member.name)} />
          ) : (
            <IconButton paths={ICONS.show} tip="Show terminal" label={`Show @${member.name}'s terminal`} onClick={() => actions.onShowTerminal(member.name)} />
          )}
          {startable ? (
            <button type="button" className="quiet-button" disabled={busy} onClick={() => void stopOrStart("memberStart")}>
              Start
            </button>
          ) : null}
        </div>
      </th>
      <CellsOf cells={lane.cells} who={`@${member.name}`} holder={member} actions={actions} />
    </tr>
  );
}

/**
 * Why a member is not getting on. For a running member it is a message held back; for one with
 * no terminal it is the board's own sentence, which says what to do.
 */
export function MemberHeld({ member }: { member: MemberView }) {
  if (!member.held) {
    return null;
  }
  return <span className="row-held">{member.running ? `Held: ${member.held}` : member.held}</span>;
}

/**
 * The terminals of a member that takes tasks, one for each task it holds, each with what it is
 * doing and what holds it: shown in the dock by a press. Nothing for one with a terminal or none
 * alone, which its row says already.
 */
export function MemberTerminals({ member, onShow }: { member: MemberView; onShow: (task: string) => void }) {
  const terminals = taskTerminals(member);
  if (terminals.length < 2) {
    return null;
  }
  return (
    <ul className="row-terminals" aria-label={`@${member.name}'s terminals`}>
      {terminals.map((terminal) => {
        const task = terminal.task ?? "";
        const shown = asTerminal(member, terminal);
        const now = memberNow(shown);
        return (
          <li key={task}>
            <button type="button" className="row-terminal" title={`Show ${task}'s terminal`} onClick={() => onShow(task)}>
              <Lamp state={now.lamp} />
              <span className="row-terminal-task">{task}</span>
              <span className="row-terminal-now">{now.text}</span>
            </button>
            {terminal.held ? <span className="row-held">{terminal.running ? `Held: ${terminal.held}` : terminal.held}</span> : null}
          </li>
        );
      })}
    </ul>
  );
}

/**
 * What the board says of a member beside its state: what was done about what an earlier
 * terminal of its left running, that it began a new conversation, and the like. As the
 * board wrote it.
 */
export function MemberNote({ member }: { member: MemberView }) {
  if (!member.note) {
    return null;
  }
  return (
    <span className="row-note" role="note">
      {member.note}
    </span>
  );
}

function CellsOf({ cells, who, holder, actions }: { cells: Cells; who: string; holder?: MemberView | undefined; actions: BoardActions }) {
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
                    <TaskCard task={task} holder={holder} onOpen={() => actions.onOpenTask(task)} />
                    {holder && hasTerminal(holder, task) ? (
                      <span className="card-terminal">
                        <IconButton paths={ICONS.show} tip="Show terminal" label={`Show ${task.id}'s terminal`} onClick={() => actions.onShowTerminal(holder.name, task.id)} />
                      </span>
                    ) : null}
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

/** Whether a task has a terminal of its own: one of its holder's, a member that takes tasks. */
export function hasTerminal(holder: MemberView, task: TaskView): boolean {
  return taskTerminals(holder).some((terminal) => terminal.task === task.id);
}

/**
 * A task on the board: its number in the colour of its state, and its result when it has one.
 * A lead's feature says whose its state is: finished by its lead, checked by the Chief, or
 * sent back (`holder`: the member whose row it is in).
 */
export function TaskCard({ task, holder, onOpen }: { task: TaskView; holder?: MemberView | null | undefined; onOpen: () => void }) {
  const route = task.assignee || task.routed ? null : "nobody yet";
  const whose = task.state === "checked" || task.state === "reopened" || task.state === "lined" || task.state === "cancelled" || (task.state === "finished" && holder?.role === "lead");
  return (
    <button type="button" className="card" data-state={task.state} onClick={onOpen}>
      <span className="card-number">{task.id}</span>
      <span className="card-title">{task.title}</span>
      {route ? <span className="card-route">{route}</span> : null}
      {whose ? <span className="card-mark">{stateWords(task, holder)}</span> : null}
      {task.state === "done" ? <span className="card-result">{task.result ?? "Done"}</span> : null}
    </button>
  );
}
