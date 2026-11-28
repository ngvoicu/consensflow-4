import { useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { Changes } from "./Changes";
import { Button, Chip, Label, Problem, Sheet } from "./parts";
import { acceptedAs } from "./words";

/** One task: what was asked, what came back, what it changed, and what the person may do. */
export function TaskSheet({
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
  const [tab, setTab] = useState<"task" | "changes">("task");
  const [busy, setBusy] = useState(false);
  const [said, setSaid] = useState<string[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [note, setNote] = useState("");
  const workers = board.seats.filter((seat) => seat.role === "worker");
  const [seat, setSeat] = useState(workers[0]?.name ?? "");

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

  return (
    <Sheet
      wide
      onClose={onClose}
      title={
        <div className="flex items-center gap-2">
          <span className="font-mono text-sm text-muted">{task.id}</span>
          <span className="truncate">{task.title}</span>
          <Chip tone={task.state === "done" ? "good" : task.state === "working" ? "brand" : "quiet"}>{task.state}</Chip>
        </div>
      }
    >
      <div className="mb-4 flex gap-2">
        <Button kind={tab === "task" ? "brand" : "plain"} onClick={() => setTab("task")}>
          Task
        </Button>
        <Button kind={tab === "changes" ? "brand" : "plain"} onClick={() => setTab("changes")} disabled={!task.copy} title={task.copy ? undefined : "It has no copy of the code yet"}>
          Changes
        </Button>
      </div>

      {tab === "changes" && task.copy ? (
        <Changes bridge={bridge} project={project} taskId={task.id} asOf={board.change} />
      ) : (
        <div className="flex flex-col gap-4">
          <section>
            <Label>Brief</Label>
            <div className="whitespace-pre-wrap text-sm text-soft">{task.brief || task.title}</div>
          </section>
          {task.result ? (
            <section>
              <Label>Result</Label>
              <div className="whitespace-pre-wrap rounded-md border border-line bg-panel px-3 py-2 text-sm text-soft">{task.result}</div>
            </section>
          ) : null}
          <section className="flex flex-wrap items-center gap-2 text-xs text-muted">
            <span>{task.assignee ? `Held by ${task.assignee}` : "Held by nobody"}</span>
            {task.copy ? <Chip title={task.copy.path}>{task.copy.branch}</Chip> : null}
          </section>

          {task.state === "backlog" && !task.assignee ? (
            <section className="flex items-center gap-2">
              <Label>Give it to</Label>
              <select
                value={seat}
                onChange={(event) => setSeat(event.target.value)}
                className="rounded-md border border-line-strong bg-panel px-2 py-1 font-mono text-xs text-soft"
              >
                {workers.map((worker) => (
                  <option key={worker.name} value={worker.name}>
                    {worker.name} · {worker.harness}
                  </option>
                ))}
              </select>
              <Button kind="brand" disabled={busy || !seat} onClick={() => void run({ call: "taskAssign", task_id: task.id, seat })}>
                Assign
              </Button>
            </section>
          ) : null}

          {task.state === "done" ? (
            <section className="flex flex-col gap-2 rounded-md border border-line bg-panel p-3">
              <div className="flex items-center gap-2">
                <Button
                  kind="brand"
                  disabled={busy}
                  onClick={() =>
                    void run({ call: "taskAccept", task_id: task.id }, (reply) => {
                      if (reply.reply === "accept") {
                        setSaid(acceptedAs(task.id, reply.outcome, reply.copy));
                      }
                    })
                  }
                >
                  Accept: merge it into the project
                </Button>
                <span className="text-xs text-muted">Its changes go into the project's checked-out branch.</span>
              </div>
              <textarea
                value={note}
                onChange={(event) => setNote(event.target.value)}
                placeholder="What to change, if you send it back"
                rows={2}
                className="w-full rounded-md border border-line-strong bg-canvas px-2 py-1.5 text-sm text-soft outline-none focus:border-brand-line"
              />
              <div>
                <Button disabled={busy || note.trim() === ""} onClick={() => void run({ call: "taskRework", task_id: task.id, note: note.trim() }, () => setNote(""))}>
                  Send it back
                </Button>
              </div>
            </section>
          ) : null}

          {said ? (
            <pre className="whitespace-pre-wrap rounded-md border border-line bg-canvas px-3 py-2 font-mono text-xs text-soft">{said.join("\n")}</pre>
          ) : null}
          {problem ? <Problem>{problem}</Problem> : null}
        </div>
      )}
    </Sheet>
  );
}
