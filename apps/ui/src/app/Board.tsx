import { useMemo, useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { KeptTask } from "../bindings/KeptTask";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { Cooldowns } from "./Cooldowns";
import { useCooldownNow, useStopStart } from "./hooks";
import { type Cells, type ChiefLane, cellOf, type GroupRole, groupMarks, type Lane, laneGroupsOf, lanesOf, waitingForYou } from "./lanes";
import { keep, kept } from "./layout";
import { LinkifiedText } from "./markdown";
import { MemberNote } from "./MemberNote";
import { Dialog, Icon, ICONS, IconButton, Lamp, Problem } from "./parts";
import { outlivesTasks } from "./roles";
import {
  asTerminal, cardNeeds, columnOf, COLUMNS, cooldownWords, inHand, memberLine,
  memberNow, restingCardWords, runsNow, stateWords, taskTerminals, terminalTitle, unsaid,
} from "./words";
import { roleName } from "./projectForms";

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
  onSaid?: ((words: string) => void) | undefined;
}

const taskNumber = (id: string) => Number(id.replace(/^T-/i, "")) || 0;

/**
 * Mirrors the host's keep rule for deleting terminal (`finished`, `checked`, `cancelled`) tasks:
 * previewed in the UI before calling the authoritative host mutation.
 */
export function finishedTaskKeepReason(task: TaskView, allTasks: readonly TaskView[]): string | null {
  if (columnOf(task.state) !== "finished") {
    return null;
  }
  if (task.state === "cancelled") {
    const waiting = [...new Set(allTasks.filter((other) => columnOf(other.state) !== "finished" && other.needs?.includes(task.id)).map((other) => other.id))].sort(
      (a, b) => taskNumber(a) - taskNumber(b),
    );
    if (waiting.length > 0) {
      return `needed by unfinished ${waiting.join(", ")}`;
    }
  }
  const continuers = allTasks
    .filter(
      (other) =>
        other.id !== task.id &&
        other.continueFrom === task.id &&
        columnOf(other.state) !== "finished",
    )
    .map((other) => other.id)
    .sort((a, b) => taskNumber(a) - taskNumber(b));
  if (continuers.length > 0) {
    return `pending continuation by ${continuers.join(", ")}`;
  }
  return null;
}

function partitionFinishedTasks(tasks: readonly TaskView[]): { finished: TaskView[]; deletable: TaskView[]; kept: KeptTask[] } {
  const finished = tasks.filter((task) => columnOf(task.state) === "finished");
  const deletable: TaskView[] = [];
  const keptList: KeptTask[] = [];
  for (const task of finished) {
    const why = finishedTaskKeepReason(task, tasks);
    if (why) {
      keptList.push({ id: task.id, why });
    } else {
      deletable.push(task);
    }
  }
  return { finished, deletable, kept: keptList };
}

/** The board: what waits for the person, then every task, a row for each member. */
export function BoardPage({ bridge, board, actions }: { bridge: Bridge; board: BoardView; actions: BoardActions }) {
  return (
    <>
      {board.project.paused ? <Paused bridge={bridge} board={board} onChanged={actions.onChanged} /> : null}
      <ForYou bridge={bridge} board={board} actions={actions} />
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
  const hasChief = board.members.some((m) => m.role === "chief" && m.backupOf === null);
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
        <span className="paused-words">
          {hasChief
            ? "No terminals run while paused. Resume restarts active seats; stopped members stay stopped."
            : "This project has no Chief yet. Hire a Chief in Project settings before resuming."}
        </span>
        <button
          type="button"
          className="primary-button"
          disabled={busy || !hasChief}
          title={hasChief ? "Resume this project" : "Hire a Chief in Project settings first"}
          onClick={resume}
        >
          {busy ? "Resuming…" : "Resume"}
        </button>
      </div>
      {problem ? <Problem>{problem}</Problem> : null}
    </section>
  );
}

/** One Counsel draft message held pending the person's approval before delivery to Chief/leads. */
export function PendingApprovalStrip({
  bridge,
  project,
  message,
  onChanged,
  onSaid,
}: {
  bridge?: Bridge | undefined;
  project: string;
  message: MessageView;
  onChanged?: (() => void) | undefined;
  onSaid?: ((words: string) => void) | undefined;
}) {
  const [busy, setBusy] = useState(false);
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(message.body);
  const [problem, setProblem] = useState<string | null>(null);

  const approve = async () => {
    if (!bridge) return;
    setBusy(true);
    setProblem(null);
    const trimmed = draft.trim();
    const answer = await ask(bridge, project, {
      call: "messageApprove",
      message_id: message.id,
      ...(editing && trimmed !== message.body.trim() ? { body: trimmed } : {}),
    });
    setBusy(false);
    if (!answer.ok) {
      setProblem(answer.why);
      return;
    }
    setEditing(false);
    onSaid?.(`Approved and sent ${message.id} to @${message.to}.`);
    onChanged?.();
  };

  const decline = async () => {
    if (!bridge) return;
    setBusy(true);
    setProblem(null);
    const answer = await ask(bridge, project, { call: "messageDecline", message_id: message.id });
    setBusy(false);
    if (!answer.ok) {
      setProblem(answer.why);
      return;
    }
    onSaid?.(`Declined ${message.id} to @${message.to}.`);
    onChanged?.();
  };

  return (
    <li className="strip" data-kind="approval" data-message={message.id}>
      <div className="strip-line">
        <span className="strip-number">{message.id}</span>
        <span className="strip-title">
          <strong>@{message.from}</strong> → <strong>@{message.to}</strong>
          {editing ? null : (
            <span className="approval-body">
              : <LinkifiedText text={message.body} />
            </span>
          )}
        </span>
        <span className="strip-route">awaiting your approval</span>
      </div>
      {editing ? (
        <textarea
          className="approval-edit"
          aria-label={`Edit ${message.id} before sending`}
          value={draft}
          rows={3}
          disabled={busy}
          onChange={(event) => setDraft(event.target.value)}
        />
      ) : null}
      {bridge ? (
        <div className="strip-actions">
          <button
            type="button"
            className="primary-button"
            disabled={busy || (editing && draft.trim() === "")}
            onClick={() => void approve()}
          >
            {busy ? "Sending…" : "Approve & send"}
          </button>
          <button
            type="button"
            className="quiet-button"
            disabled={busy}
            onClick={() => {
              setDraft(message.body);
              setEditing((was) => !was);
            }}
          >
            {editing ? "Cancel edit" : "Edit"}
          </button>
          <button type="button" className="danger-button" disabled={busy} onClick={() => void decline()}>
            Decline
          </button>
        </div>
      ) : null}
      {problem ? <Problem>{problem}</Problem> : null}
    </li>
  );
}

/** What waits for the person: pending Counsel drafts, what was written to them, and blocked terminals. */
export function ForYou({
  bridge,
  board,
  actions,
}: {
  bridge?: Bridge | undefined;
  board: BoardView;
  actions: Pick<BoardActions, "onShowTerminal" | "onInbox"> & Partial<Pick<BoardActions, "onChanged" | "onSaid">>;
}) {
  const waits = waitingForYou(board);
  return (
    <section className="foryou" data-empty={waits.count === 0 ? "true" : undefined} aria-label="For you">
      <div className="foryou-head">
        <h2 className="foryou-name">For you</h2>
        <span className="foryou-status">{waits.count === 0 ? "Nothing waiting" : `${waits.count} waiting`}</span>
      </div>
      {waits.count > 0 ? (
        <ul className="strips">
          {waits.pendingApprovals.map((pending) => (
            <PendingApprovalStrip
              key={pending.id}
              bridge={bridge}
              project={board.project.slug}
              message={pending}
              onChanged={actions.onChanged}
              onSaid={actions.onSaid}
            />
          ))}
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
                  {waits.unread === 1 ? "1 unread message" : `${waits.unread} unread messages`} in your board inbox.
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

type TasksById = ReadonlyMap<string, TaskView>;
type CardData = { byId: TasksById; members: readonly MemberView[]; nowMs: number };

function Kanban({ bridge, board, actions }: { bridge: Bridge; board: BoardView; actions: BoardActions }) {
  const byId = useMemo(() => new Map(board.tasks.map((task) => [task.id, task])), [board.tasks]);
  const lanes = lanesOf(board);
  const groups = laneGroupsOf(lanes.workers);
  const roleKeys = groups.map((group) => group.role);
  // Folded role groups kept per project in this browser. Open at first so work stays in view;
  // each role band folds independently and shows live state marks when folded (CF3 style).
  const [folded, setFolded] = useState<Set<GroupRole>>(() => readFoldedGroups(board.project.slug, roleKeys));
  const [confirmClear, setConfirmClear] = useState(false);
  // Countdowns move on their own: redrawn every 30 seconds while a cooldown has time left, and as it ends.
  const nowMs = useCooldownNow(board.members, 30_000, board.tasks);
  const cards = { byId, members: board.members, nowMs };
  const { finished, deletable, kept: keptTasks } = partitionFinishedTasks(board.tasks);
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
    <>
      <Cooldowns board={board} nowMs={nowMs} />
      <table className="kanban">
        <thead>
          <tr>
            <th className="kanban-staff" scope="col">
              Team
            </th>
            {COLUMNS.map((column) => (
              <th key={column.state} scope="col" data-state={column.state}>
                {column.title}
                {column.state === "finished" && finished.length > 0 ? (
                  <IconButton
                    className="delete-finished"
                    paths={ICONS.remove}
                    tip="Delete finished tasks"
                    label="Delete finished tasks"
                    onClick={() => setConfirmClear(true)}
                  />
                ) : null}
              </th>
            ))}
          </tr>
        </thead>
      {lanes.chief ? (
        <tbody>
          <ChiefRow lane={lanes.chief} cards={cards} actions={actions} />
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
              : group.lanes.map((lane) => (
                  <WorkerRow key={lane.member.name} bridge={bridge} board={board} cards={cards} lane={lane} actions={actions} />
                ))}
          </tbody>
        );
      })}
      </table>
      {confirmClear ? (
        <DeleteFinishedDialog
          bridge={bridge}
          slug={board.project.slug}
          finishedCount={finished.length}
          deletable={deletable}
          kept={keptTasks}
          onSaid={actions.onSaid}
          onChanged={actions.onChanged}
          onClose={() => setConfirmClear(false)}
        />
      ) : null}
    </>
  );
}

function DeleteFinishedDialog({
  bridge,
  slug,
  finishedCount,
  deletable,
  kept,
  onSaid,
  onChanged,
  onClose,
}: {
  bridge: Bridge;
  slug: string;
  finishedCount: number;
  deletable: TaskView[];
  kept: KeptTask[];
  onSaid?: ((words: string) => void) | undefined;
  onChanged: () => void;
  onClose: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);

  const confirm = async () => {
    setBusy(true);
    setRefusal(null);
    const answer = await ask(bridge, slug, { call: "tasksDeleteFinished" });
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "tasksDeleted") {
      const count = answer.reply.deleted.length;
      const keptCount = answer.reply.kept.length;
      const base =
        count === 0
          ? "No finished tasks were deleted."
          : count === 1
            ? `Deleted ${answer.reply.deleted[0]}.`
            : `Deleted ${count} finished tasks.`;
      onSaid?.(keptCount > 0 ? `${base} Kept ${keptCount} still referenced by unfinished tasks.` : base);
    } else {
      onSaid?.("Deleted finished tasks.");
    }
    onClose();
    onChanged();
  };

  return (
    <Dialog kind="settings" labelledBy="delete-finished-title" onClose={onClose}>
      <div className="dialog-form">
        <h2 id="delete-finished-title">Delete finished tasks</h2>
        {deletable.length > 0 ? (
          <>
            <p className="dialog-help">
              Delete{" "}
              <strong>
                {deletable.length === 1 ? `1 finished task (${deletable[0]?.id})` : `${deletable.length} finished tasks`}
              </strong>{" "}
              from the board? Includes finished, checked, and cancelled tasks in this column.
            </p>
            <p className="dialog-help">
              You won't be able to inspect deleted tasks with <code>task_show</code> or continue from their IDs with <code>after</code>.
              Project files on disk and archived conversation history will <strong>not</strong> be touched.
            </p>
          </>
        ) : finishedCount === 0 ? (
          <p className="dialog-help">No finished tasks remain on the board.</p>
        ) : (
          <p className="dialog-help">
            None of the {finishedCount === 1 ? "1 finished task" : `${finishedCount} finished tasks`} can be deleted yet
            because unfinished tasks still reference {finishedCount === 1 ? "it" : "them"}.
          </p>
        )}
        {kept.length > 0 ? (
          <div className="dialog-kept-block">
            <p className="dialog-help">Kept on the board ({kept.length}):</p>
            <ul className="dialog-kept">
              {kept.map((item) => (
                <li key={item.id}>
                  <code>{item.id}</code> — {item.why}
                </li>
              ))}
            </ul>
          </div>
        ) : null}
        {refusal ? (
          <p className="dialog-refusal" role="alert">
            {refusal}
          </p>
        ) : null}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" disabled={busy} autoFocus onClick={onClose}>
            {deletable.length === 0 ? "Close" : "Cancel"}
          </button>
          {deletable.length > 0 ? (
            <button type="button" className="danger-button" disabled={busy} onClick={() => void confirm()}>
              {busy ? "Deleting…" : "Delete finished"}
            </button>
          ) : null}
        </div>
      </div>
    </Dialog>
  );
}

/** Permanent top Chief lane when a Chief is staffed (or unassigned/departed tasks when no Chief exists). */
function ChiefRow({ lane, cards, actions }: { lane: ChiefLane; cards: CardData; actions: BoardActions }) {
  return (
    <tr className="chief-lane" data-role="chief">
      <th className="row-head" scope="row">
        <div className="row-title">
          {lane.member ? <Lamp state={memberNow(lane.member, cards.nowMs).lamp} /> : null}
          <span className="row-name">{lane.member ? "Chief of Staff" : "Unassigned"}</span>
        </div>
        <span className="row-meta">Unassigned tasks</span>
        {lane.member ? <MemberNote member={lane.member} /> : null}
      </th>
      <CellsOf cells={lane.cells} cards={cards} who={lane.member ? "Chief of Staff" : "unassigned"} actions={actions} />
    </tr>
  );
}

function WorkerRow({
  bridge,
  board,
  cards,
  lane,
  actions,
}: {
  bridge: Bridge;
  board: BoardView;
  cards: CardData;
  lane: Lane;
  actions: BoardActions;
}) {
  const { member } = lane;
  const now = memberNow(member, cards.nowMs);
  const cooldown = cooldownWords(member, cards.nowMs);
  const { problem, busy, stopOrStart } = useStopStart(bridge, board.project.slug, member.name, actions.onChanged);
  const isShown = actions.shown.includes(member.name);
  const isBackup = member.backupOf !== null;
  const isLeadBackup = member.role === "lead" && isBackup;
  const standing = outlivesTasks(member.role) && !isBackup;
  const startable =
    !board.project.paused &&
    !member.running &&
    !isLeadBackup &&
    (standing
      ? member.stopped || member.off === "ended" || member.off === "ready" || member.held !== null
      : member.stopped || member.off === "ended" || member.held !== null);
  const label = roleName(member.role);
  return (
    <tr
      data-shade={lane.shade}
      data-role={member.role}
      data-member={member.name}
      data-backup={isBackup ? "true" : undefined}
    >
      <th className="row-head" scope="row">
        <div className="row-title">
          <Lamp state={now.lamp} />
          <span className="row-name">@{member.name}</span>
          {member.unread > 0 ? (
            <span className="row-unread" title="Unread board messages">
              {member.unread} unread
            </span>
          ) : null}
        </div>
        <span className="row-meta">
          {isBackup ? `backup of @${member.backupOf}` : member.tier ? `${member.tier} ${label}` : label} · {memberLine(member)}
        </span>
        {runsNow(member) ? <span className="row-runs">{runsNow(member)}</span> : null}
        <span className="row-status" data-state={now.lamp}>
          {now.text}
        </span>
        {cooldown ? <span className="row-held">{cooldown}</span> : null}
        <MemberHeld member={member} />
        <MemberNote member={member} />
        <MemberTerminals member={member} onShow={(task) => actions.onShowTerminal(member.name, task)} />
        {unsaid(problem, member) ? <span className="row-refused">{unsaid(problem, member)}</span> : null}
        <div className="row-tools">
          {isLeadBackup ? null : isShown ? (
            <IconButton paths={ICONS.hide} tip="Hide terminal" label={`Hide @${member.name}'s terminal`} onClick={() => actions.onHideTerminal(member.name)} />
          ) : (
            <IconButton paths={ICONS.show} tip="Show terminal" label={`Show @${member.name}'s terminal`} onClick={() => actions.onShowTerminal(member.name)} />
          )}
          {startable ? (
            <button type="button" className="quiet-button" disabled={busy} onClick={() => void stopOrStart("memberStart")}>
              Start
            </button>
          ) : cooldown && !board.project.paused ? (
            <button type="button" className="quiet-button" title="End the cooldown and try this member now" disabled={busy} onClick={() => void stopOrStart("memberStart")}>
              Try again
            </button>
          ) : null}
        </div>
      </th>
      <CellsOf cells={lane.cells} cards={cards} who={`@${member.name}`} holder={member} actions={actions} />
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

function CellsOf({ cells, cards, who, holder, actions }: { cells: Cells; cards: CardData; who: string; holder?: MemberView | undefined; actions: BoardActions }) {
  return (
    <>
      {COLUMNS.map((column) => {
        const cell = cellOf(cells[column.state]);
        return (
          <td key={column.state} data-state={column.state} data-label={column.title}>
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
                    <TaskCard
                      task={task}
                      byId={cards.byId}
                      holder={holder}
                      resting={restingCardWords(task, cards.members, cards.nowMs)}
                      onOpen={() => actions.onOpenTask(task)}
                    />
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
export function TaskCard({ task, byId, holder, resting, onOpen }: { task: TaskView; byId?: TasksById; holder?: MemberView | null | undefined; resting?: string | null; onOpen: () => void }) {
  const route = task.assignee || task.routed ? null : "unassigned";
  const needs = byId && cardNeeds(task, byId);
  const whose = task.state === "checked" || task.state === "reopened" || task.state === "lined" || task.state === "cancelled" || (task.state === "finished" && holder?.role === "lead");
  return (
    <button type="button" className="card" data-state={task.state} onClick={onOpen}>
      <span className="card-number">{task.id}</span>
      <span className="card-title">{task.title}</span>
      {route ? <span className="card-route">{route}</span> : null}
      {whose ? (
        <span className="card-mark">
          {stateWords(task, holder, needs?.shown)}
          {resting ? <span className="card-resting">{resting}</span> : null}
        </span>
      ) : null}
      {task.state === "done" ? <span className="card-result">{task.result ?? "Done"}</span> : null}
      {needs ? (
        <span className="card-needs">
          needs{" "}
          {needs.shown.map((id, index) => (
            <span key={id} data-cancelled={needs.cancelled.has(id) || undefined}>
              <span className="card-need-id">{id}</span>
              {needs.cancelled.has(id) ? " (cancelled)" : null}
              {index < needs.shown.length - 1 ? ", " : null}
            </span>
          ))}
          {needs.more > 0 ? ` +${needs.more}` : null}
        </span>
      ) : null}
    </button>
  );
}
