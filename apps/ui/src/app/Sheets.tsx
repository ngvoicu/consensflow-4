import { useEffect, useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { MessageView } from "../bindings/MessageView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { Button, Chip, Label, Problem, Sheet } from "./parts";

/** What was written to the person on the board. Reading it here reads it, as `cf4 inbox` does. */
export function InboxSheet({ bridge, project, onClose, onChanged }: { bridge: Bridge; project: string; onClose: () => void; onChanged: () => void }) {
  const [messages, setMessages] = useState<MessageView[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [answers, setAnswers] = useState<Record<string, string>>({});
  const [sent, setSent] = useState<Record<string, boolean>>({});

  useEffect(() => {
    let current = true;
    void ask(bridge, project, { call: "inbox" }).then((answer) => {
      if (!current) {
        return;
      }
      if (answer.ok && answer.reply.reply === "inbox") {
        setMessages(answer.reply.messages);
        onChanged();
      } else {
        setProblem(answer.ok ? "the board answered something else" : answer.why);
      }
    });
    return () => {
      current = false;
    };
    // Read once, when the sheet is opened.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [bridge, project]);

  const reply = async (message: MessageView) => {
    const body = (answers[message.id] ?? "").trim();
    if (!body) {
      return;
    }
    const answer = await ask(bridge, project, { call: "answer", message_id: message.id, body });
    if (answer.ok) {
      setSent((was) => ({ ...was, [message.id]: true }));
      onChanged();
    } else {
      setProblem(answer.why);
    }
  };

  return (
    <Sheet title="For you" onClose={onClose}>
      {problem ? <Problem>{problem}</Problem> : null}
      {messages === null && !problem ? <div className="text-sm text-muted">Reading…</div> : null}
      {messages?.length === 0 ? <div className="text-sm text-muted">Nothing new for you.</div> : null}
      <ul className="flex flex-col gap-3">
        {messages?.map((message) => (
          <li key={message.id} className="rounded-md border border-line bg-panel p-3">
            <div className="mb-1 flex items-center gap-2 font-mono text-[11px] text-muted">
              <span>{message.id}</span>
              <Chip tone={message.kind === "question" ? "warn" : "quiet"}>{message.kind}</Chip>
              <span>from {message.from}</span>
              {message.taskId ? <span>· {message.taskId}</span> : null}
            </div>
            <div className="whitespace-pre-wrap text-sm text-soft">{message.body}</div>
            {message.kind === "question" ? (
              sent[message.id] ? (
                <div className="mt-2 text-xs text-good">Answered.</div>
              ) : (
                <div className="mt-2 flex gap-2">
                  <input
                    value={answers[message.id] ?? ""}
                    onChange={(event) => setAnswers((was) => ({ ...was, [message.id]: event.target.value }))}
                    placeholder="Your answer"
                    className="min-w-0 flex-1 rounded-md border border-line-strong bg-canvas px-2 py-1 text-sm text-soft outline-none focus:border-brand-line"
                  />
                  <Button kind="brand" onClick={() => void reply(message)}>
                    Answer
                  </Button>
                </div>
              )
            ) : null}
          </li>
        ))}
      </ul>
    </Sheet>
  );
}

/** A new task: written here, on the board at once; given to a worker now or later. */
export function NewTaskSheet({ bridge, board, onClose, onChanged }: { bridge: Bridge; board: BoardView; onClose: () => void; onChanged: () => void }) {
  const [title, setTitle] = useState("");
  const [brief, setBrief] = useState("");
  const [seat, setSeat] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const workers = board.seats.filter((one) => one.role === "worker");

  const add = async () => {
    setBusy(true);
    setProblem(null);
    const answer = await ask(bridge, board.project.slug, { call: "taskNew", title: title.trim(), brief: brief.trim(), assignee: seat || null });
    setBusy(false);
    if (answer.ok) {
      onChanged();
      onClose();
    } else {
      setProblem(answer.why);
    }
  };

  const field = "w-full rounded-md border border-line-strong bg-canvas px-2 py-1.5 text-sm text-soft outline-none focus:border-brand-line";
  return (
    <Sheet title="New task" onClose={onClose}>
      <div className="flex flex-col gap-4">
        <div>
          <Label>Title</Label>
          <input autoFocus value={title} onChange={(event) => setTitle(event.target.value)} className={field} />
        </div>
        <div>
          <Label>Brief</Label>
          <textarea value={brief} onChange={(event) => setBrief(event.target.value)} rows={8} className={field} placeholder="What is to be done, and how you will know it is" />
        </div>
        <div>
          <Label>Give it to</Label>
          <select value={seat} onChange={(event) => setSeat(event.target.value)} className={field}>
            <option value="">nobody yet (it waits in the backlog)</option>
            {workers.map((worker) => (
              <option key={worker.name} value={worker.name}>
                {worker.name} · {worker.harness}
              </option>
            ))}
          </select>
        </div>
        {problem ? <Problem>{problem}</Problem> : null}
        <div>
          <Button kind="brand" disabled={busy || title.trim() === ""} onClick={() => void add()}>
            Put it on the board
          </Button>
        </div>
      </div>
    </Sheet>
  );
}
