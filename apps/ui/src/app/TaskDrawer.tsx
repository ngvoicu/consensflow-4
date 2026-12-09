import { useEffect, useMemo, useRef, useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { finishedTaskKeepReason } from "./Board";
import { useBoardLog } from "./boardMessages";
import { BoardMessageEntry, LoadOlderMessages } from "./dialogs/TeamInboxDialog";
import { LinkifiedText } from "./markdown";
import { Problem } from "./parts";
import { takesTasks } from "./roles";
import { acceptedAs, columnOf, harnessName, stateWords, taskTerminals } from "./words";

/**
 * One task: what was asked, what came back, and what the person may do.
 * Its head (its title, how it stands, its buttons) stays at the top; the rest scrolls.
 */
export function TaskDrawer({
  bridge,
  board,
  task,
  onShowTerminal,
  onSaid,
  onClose,
  onChanged,
  onOpenTeamInbox,
}: {
  bridge: Bridge;
  board: BoardView;
  task: TaskView;
  /** Brings this task's terminal into view in the dock. */
  onShowTerminal?: (member: string, task: string) => void;
  onSaid?: ((words: string) => void) | undefined;
  onClose: () => void;
  onChanged: () => void;
  /** Opens the Team inbox narrowed to this task. */
  onOpenTeamInbox?: ((taskId: string) => void) | undefined;
}) {
  const project = board.project.slug;
  const [busy, setBusy] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [said, setSaid] = useState<string[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [note, setNote] = useState("");
  // Human-assignable members: task-taking primaries only (Chief assigns features to Leads).
  const workers = board.members.filter((m) => takesTasks(m.role) && m.backupOf === null);
  const [pickedMember, setMember] = useState(workers[0]?.name ?? "");
  const member = workers.some((w) => w.name === pickedMember) ? pickedMember : (workers[0]?.name ?? "");
  const holder = board.members.find((one) => one.name === task.assignee);
  const isTerminal = columnOf(task.state) === "finished";
  const keepReason = isTerminal ? finishedTaskKeepReason(task, board.tasks) : null;
  const run = async (call: Parameters<typeof ask>[2], after?: (reply: Extract<Awaited<ReturnType<typeof ask>>, { ok: true }>["reply"]) => void) => {
    setBusy(true);
    setProblem(null);
    setSaid(null);
    const answer = await ask(bridge, project, call);
    setBusy(false);
    if (answer.ok) {
      after?.(answer.reply);
      onChanged();
    } else {
      setProblem(answer.why);
    }
  };
  // Accepting is accepting its result: the task is finished. The work is in the project's
  // folder already, and nothing there is changed.
  const accept = () =>
    run({ call: "taskAccept", task_id: task.id }, (reply) => {
      if (reply.reply === "accept") {
        setSaid(acceptedAs(task.id));
      }
    });

  const stands = stateWords(task, holder);
  // It takes the keyboard as it opens: Esc closes it, and Tab goes to its buttons.
  const drawer = useRef<HTMLElement>(null);
  useEffect(() => {
    drawer.current?.focus({ preventScroll: true });
  }, []);
  return (
    <aside
      className="drawer"
      ref={drawer}
      tabIndex={-1}
      data-state={task.state}
      aria-label={`Task ${task.id}`}
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          onClose();
        }
      }}
    >
      <div className="drawer-top">
        <div className="drawer-head">
          <h2 className="drawer-title">
            <span className="card-number">{task.id}</span>
            <span>{task.title}</span>
          </h2>
          <button type="button" className="quiet-button" onClick={onClose}>
            Close
          </button>
        </div>
        <p className="drawer-meta">
          {stands} · {holder ? `assigned to @${holder.name} (${harnessName(holder.harness)})` : task.assignee ? `assigned to @${task.assignee}` : "unassigned"}
        </p>
        {holder && onShowTerminal && taskTerminals(holder).some((terminal) => terminal.task === task.id) ? (
          <div className="drawer-actions">
            <button type="button" className="quiet-button" onClick={() => onShowTerminal(holder.name, task.id)}>
              Show terminal
            </button>
            <span className="drawer-hint">
              {task.id}'s own terminal, where @{holder.name} works on it.
            </span>
          </div>
        ) : null}

        {task.state === "backlog" && !task.assignee ? (
          <div className="drawer-actions">
            <select aria-label="Give it to" value={member} onChange={(event) => setMember(event.target.value)}>
              {workers.map((worker) => (
                <option key={worker.name} value={worker.name}>
                  @{worker.name} · {harnessName(worker.harness)}
                </option>
              ))}
            </select>
            <button type="button" className="primary-button" disabled={busy || !member} onClick={() => void run({ call: "taskAssign", task_id: task.id, member })}>
              Give it to this worker
            </button>
          </div>
        ) : null}

        {task.state === "done" ? (
          <div className="drawer-actions" data-accept="ready">
            <button type="button" className="primary-button" disabled={busy} onClick={() => void accept()}>
              Accept its result
            </button>
            <span className="drawer-hint">The work is in the project's folder already. Accepting finishes the task and changes nothing there.</span>
          </div>
        ) : null}

        {isTerminal ? (
          <div className="drawer-actions" data-delete={confirmDelete ? "confirm" : "ready"}>
            {confirmDelete ? (
              <>
                <span className="drawer-hint">Delete {task.id} from the board? Files on disk and conversation history stay untouched.</span>
                <button
                  type="button"
                  className="danger-button"
                  disabled={busy}
                  onClick={() =>
                    void run({ call: "taskDelete", task_id: task.id }, () => {
                      onSaid?.(`Deleted ${task.id}.`);
                      onClose();
                    })
                  }
                >
                  {busy ? "Deleting…" : "Confirm delete"}
                </button>
                <button type="button" className="quiet-button" disabled={busy} onClick={() => setConfirmDelete(false)}>
                  Cancel
                </button>
              </>
            ) : (
              <>
                {keepReason ? <span className="drawer-hint">Cannot delete yet: {keepReason}.</span> : null}
                <button type="button" className="danger-button" disabled={busy || keepReason !== null} onClick={() => setConfirmDelete(true)}>
                  Delete task
                </button>
              </>
            )}
          </div>
        ) : null}

        {said ? <pre className="drawer-said">{said.join("\n")}</pre> : null}
        {problem ? <Problem>{problem}</Problem> : null}
      </div>

      <div className="drawer-body">
        <section className="drawer-section" data-section="brief">
          <h3 className="drawer-section-head">Brief</h3>
          <p className="drawer-text">
            <LinkifiedText text={task.brief || task.title} />
          </p>
        </section>

        {task.result ? (
          <section className="drawer-section" data-section="result">
            <h3 className="drawer-section-head">Result</h3>
            <p className="drawer-text">
              <LinkifiedText text={task.result} />
            </p>
          </section>
        ) : null}

        {task.checked ? (
          <section className="drawer-section" data-section="checked">
            <h3 className="drawer-section-head">{stateWords(task, holder)}: what was verified</h3>
            <p className="drawer-text">
              <LinkifiedText text={task.checked.what} />
            </p>
          </section>
        ) : null}

        {task.state === "done" ? (
          <section className="drawer-section" data-section="rework">
            <h3 className="drawer-section-head">Send it back</h3>
            <textarea aria-label="What to change" value={note} onChange={(event) => setNote(event.target.value)} placeholder="What to change, if you send it back" rows={2} />
            <div className="drawer-actions">
              <button type="button" className="quiet-button" disabled={busy || note.trim() === ""} onClick={() => void run({ call: "taskRework", task_id: task.id, note: note.trim() }, () => setNote(""))}>
                Send it back
              </button>
            </div>
          </section>
        ) : null}

        <TaskMessages bridge={bridge} board={board} taskId={task.id} onOpenTeamInbox={onOpenTeamInbox} />
      </div>
    </aside>
  );
}

/**
 * Every board message tied to the task, oldest first, each with how it stands on its way:
 * the brief that sent it, questions and answers, notes, send-backs, results, reminders,
 * hand-overs, and what was withheld. Read with `logPage` for this task only, its latest page
 * first and earlier ones on asking, so nothing is marked read; what fails to read is said
 * here, and the task's own buttons above go on working.
 */
function TaskMessages({
  bridge,
  board,
  taskId,
  onOpenTeamInbox,
}: {
  bridge: Bridge;
  board: BoardView;
  taskId: string;
  onOpenTeamInbox?: ((taskId: string) => void) | undefined;
}) {
  const log = useBoardLog(bridge, board.project.slug, board.change, { taskId });
  const thread = useMemo(() => (log.messages ?? []).filter((message) => message.taskId === taskId), [log.messages, taskId]);
  const loaded = log.messages !== null;
  const more = loaded && log.hasMore;
  return (
    <section className="drawer-section" data-section="messages" aria-busy={log.loading}>
      <div className="drawer-section-bar">
        <h3 className="drawer-section-head">{loaded ? `Messages (${thread.length}${more ? "+" : ""})` : "Messages"}</h3>
        {onOpenTeamInbox ? (
          <button type="button" className="quiet-button drawer-section-link" onClick={() => onOpenTeamInbox(taskId)}>
            Open in Team inbox
          </button>
        ) : null}
      </div>
      {log.problem ? (
        <div className="drawer-thread-problem" role="alert">
          <span>{loaded ? `Could not refresh the messages: ${log.problem}` : `Could not read the messages: ${log.problem}`}</span>
          <button type="button" className="quiet-button" disabled={log.loading} onClick={log.refresh}>
            Try again
          </button>
        </div>
      ) : null}
      {!loaded ? (
        log.problem ? null : <p className="drawer-hint">Reading messages…</p>
      ) : thread.length === 0 && !more ? (
        <p className="drawer-hint">No board messages recorded for this task yet.</p>
      ) : (
        <>
          {more ? <LoadOlderMessages log={log} label="Load earlier messages" at="top" /> : null}
          {thread.length > 0 ? (
            <ol className="board-messages">
              {thread.map((message) => (
                <BoardMessageEntry key={message.id} message={message} />
              ))}
            </ol>
          ) : null}
        </>
      )}
    </section>
  );
}
