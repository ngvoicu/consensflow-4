import { useEffect, useReducer, useRef, useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { RemoveOutcome } from "../bindings/RemoveOutcome";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { NOTHING_SHOWN, shownWork, workToAccept } from "../state/shownWork";
import { Changes } from "./Changes";
import { Problem } from "./parts";
import { acceptedAs, COLUMNS, copyGoneAs, harnessName } from "./words";

/**
 * One task: what was asked, what came back, what it changed, and what the person may do.
 * Its head (its title, how it stands, its buttons) stays at the top; the rest scrolls.
 */
export function TaskDrawer({
  bridge,
  board,
  task,
  onClose,
  onChanged,
}: {
  bridge: Bridge;
  board: BoardView;
  task: TaskView;
  onClose: () => void;
  onChanged: () => void;
}) {
  const project = board.project.slug;
  const [busy, setBusy] = useState(false);
  const [said, setSaid] = useState<string[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [note, setNote] = useState("");
  // What the board said when asked to remove this task's kept copy.
  const [kept, setKept] = useState<Extract<RemoveOutcome, { reason: "kept" }> | null>(null);
  const workers = board.seats.filter((seat) => seat.role === "worker");
  const [seat, setSeat] = useState(workers[0]?.name ?? "");
  const holder = board.seats.find((one) => one.name === task.assignee);
  // Open at first while the task waits to be accepted: its changes are what is looked at then.
  const [changesOpen, setChangesOpen] = useState(task.state === "done");

  // Accept merges the changes that are shown here, and names them: the work on the screen,
  // once the person has looked at it. When the board refuses because the work changed
  // since, the changes are read again and laid open.
  const [shown, onWork] = useReducer(shownWork, NOTHING_SHOWN);
  const [looks, setLooks] = useState(0);
  const run = async (call: Parameters<typeof ask>[2], after?: (reply: Extract<Awaited<ReturnType<typeof ask>>, { ok: true }>["reply"]) => void, refused?: () => void) => {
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
      refused?.();
    }
  };
  const accept = () => {
    const work = workToAccept(shown);
    if (work === null) {
      // Nothing is on the screen to accept: its changes are laid open, and nothing is asked
      // of the board.
      setChangesOpen(true);
      setSaid(null);
      setProblem("Look at its changes first: Accept merges what is shown here.");
      return;
    }
    void run(
      { call: "taskAccept", task_id: task.id, shown: work },
      (reply) => {
        if (reply.reply === "accept") {
          setSaid(acceptedAs(task.id, reply.outcome, reply.copy));
        }
      },
      () => {
        setChangesOpen(true);
        setLooks((n) => n + 1);
      },
    );
  };
  const removeCopy = (anyway: boolean) =>
    run({ call: "copyRemove", task_id: task.id, anyway }, (reply) => {
      if (reply.reply !== "copyRemoved") {
        return;
      }
      if (reply.outcome.reason === "kept") {
        setKept(reply.outcome);
      } else {
        setKept(null);
        setSaid(copyGoneAs(task.id, reply.outcome));
      }
    });

  const stands = COLUMNS.find((column) => column.state === task.state)?.title ?? task.state;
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
          {task.copy ? ` · ${task.copy.branch}` : ""}
        </p>

        {task.state === "backlog" && !task.assignee ? (
          <div className="drawer-actions">
            <select aria-label="Give it to" value={seat} onChange={(event) => setSeat(event.target.value)}>
              {workers.map((worker) => (
                <option key={worker.name} value={worker.name}>
                  @{worker.name} · {harnessName(worker.harness)}
                </option>
              ))}
            </select>
            <button type="button" className="primary-button" disabled={busy || !seat} onClick={() => void run({ call: "taskAssign", task_id: task.id, seat })}>
              Give it to this worker
            </button>
          </div>
        ) : null}

        {task.state === "done" && shown.moved ? (
          // The work changed while its changes were open: what is drawn now came under the
          // person's eyes, perhaps a moment before a press. They say when they have looked.
          <div className="drawer-actions" data-accept="moved">
            <span className="drawer-hint">Its changes were changed while you had them open. Below is how they are now.</span>
            <button type="button" className="quiet-button" onClick={() => onWork({ kind: "looked" })}>
              I have looked at them
            </button>
          </div>
        ) : task.state === "done" ? (
          <div className="drawer-actions" data-accept="ready">
            <button type="button" className="primary-button" disabled={busy} onClick={accept}>
              Accept: merge it into the project
            </button>
            <span className="drawer-hint">The changes shown below go into the project's checked-out branch, and nothing written after them.</span>
          </div>
        ) : null}

        {said ? <pre className="drawer-said">{said.join("\n")}</pre> : null}
        {problem ? <Problem>{problem}</Problem> : null}
      </div>

      <div className="drawer-body">
        <section className="drawer-section" data-section="brief">
          <h3 className="drawer-section-head">Brief</h3>
          <p className="drawer-text">{task.brief || task.title}</p>
        </section>

        {task.result ? (
          <section className="drawer-section" data-section="result">
            <h3 className="drawer-section-head">Result</h3>
            <p className="drawer-text">{task.result}</p>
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

        {task.state === "finished" && task.copy ? (
          <section className="drawer-section" data-section="kept">
            <h3 className="drawer-section-head">Its copy is kept</h3>
            <p className="drawer-text">Its copy was kept when it was accepted: something in it exists nowhere else.</p>
            <p className="drawer-path">{task.copy.path}</p>
            {kept ? (
              <div className="drawer-kept">
                Kept: {kept.explanation}.
                {kept.blocking_paths.length > 0 ? (
                  <ul>
                    {kept.blocking_paths.map((path) => (
                      <li key={path}>{path}</li>
                    ))}
                  </ul>
                ) : null}
              </div>
            ) : null}
            <div className="drawer-actions">
              <button type="button" className="quiet-button" disabled={busy} onClick={() => void removeCopy(false)}>
                {kept ? "Look again" : "Remove it if nothing would be lost"}
              </button>
              {/* Offered only where the person's word would remove it: not for a program
                  working in it, a copy that was moved, or in answer to that word itself. */}
              {kept?.anyway_removes ? (
                <button type="button" className="danger-button" disabled={busy} title="The copy goes with everything named above" onClick={() => void removeCopy(true)}>
                  Remove it with what it holds
                </button>
              ) : null}
            </div>
          </section>
        ) : null}

        {task.copy ? (
          <details className="drawer-section" data-section="changes" open={changesOpen} onToggle={(event) => setChangesOpen(event.currentTarget.open)}>
            <summary className="drawer-section-head">
              Changes
              <span className="drawer-count">{task.copy.branch}</span>
            </summary>
            {/* Read when they are looked at, and again as the board changes. */}
            {changesOpen ? <Changes bridge={bridge} project={project} taskId={task.id} asOf={board.change + looks} onWork={onWork} /> : null}
          </details>
        ) : null}
      </div>
    </aside>
  );
}
