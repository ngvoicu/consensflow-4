import { useEffect, useRef, useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { finishedTaskKeepReason } from "./Board";
import { LinkifiedText } from "./markdown";
import { Problem } from "./parts";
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
}: {
  bridge: Bridge;
  board: BoardView;
  task: TaskView;
  /** Brings this task's terminal into view in the dock. */
  onShowTerminal?: (member: string, task: string) => void;
  onSaid?: ((words: string) => void) | undefined;
  onClose: () => void;
  onChanged: () => void;
}) {
  const project = board.project.slug;
  const [busy, setBusy] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [said, setSaid] = useState<string[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [note, setNote] = useState("");
  const [verified, setVerified] = useState("");
  // Who a task may be given to: a worker (never a backup), or a lead for a feature of its own (`ARCH-27`).
  const workers = board.members.filter((m) => m.role !== "chief" && m.backupOf === null);
  const [pickedMember, setMember] = useState(workers[0]?.name ?? "");
  const member = workers.some((w) => w.name === pickedMember) ? pickedMember : (workers[0]?.name ?? "");
  const holder = board.members.find((one) => one.name === task.assignee);
  // A lead's feature, finished by it: checked by you (or the Chief), or sent back to it.
  const leadsFinished = holder?.role === "lead" && (task.state === "finished" || task.state === "checked");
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
          {stands} · {holder ? `held by @${holder.name} (${harnessName(holder.harness)})` : task.assignee ? `held by @${task.assignee}` : "held by nobody yet"}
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

        {leadsFinished ? (
          <section className="drawer-section" data-section="check">
            <h3 className="drawer-section-head">Record what you verified</h3>
            <textarea aria-label="What you verified yourself, and how" value={verified} onChange={(event) => setVerified(event.target.value)} placeholder="What you verified yourself, and how" rows={2} />
            <div className="drawer-actions">
              <button
                type="button"
                className="primary-button"
                disabled={busy || verified.trim() === ""}
                onClick={() => void run({ call: "taskCheck", task_id: task.id, what: verified.trim() }, () => setVerified(""))}
              >
                Record the check
              </button>
              <span className="drawer-hint">The feature is shown as checked by you, with what you wrote.</span>
            </div>
          </section>
        ) : null}

        {leadsFinished ? (
          <section className="drawer-section" data-section="rework">
            <h3 className="drawer-section-head">Send it back to @{holder.name}</h3>
            <textarea aria-label="The defect, and how to see it" value={note} onChange={(event) => setNote(event.target.value)} placeholder="The defect, and how to see it" rows={2} />
            <div className="drawer-actions">
              <button type="button" className="quiet-button" disabled={busy || note.trim() === ""} onClick={() => void run({ call: "taskRework", task_id: task.id, note: note.trim() }, () => setNote(""))}>
                Send it back
              </button>
              <span className="drawer-hint">It goes to the lead beside whatever it holds now, and its new finish comes to you.</span>
            </div>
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
      </div>
    </aside>
  );
}
