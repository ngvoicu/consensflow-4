import { useEffect, useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { MessageView } from "../bindings/MessageView";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { TaskCard } from "./Board";
import { Dialog } from "./parts";
import { harnessName } from "./words";

/** What was written to the person on the board. Reading it here reads it, as `cf4 inbox` does. */
export function InboxDialog({ bridge, project, onClose, onChanged }: { bridge: Bridge; project: string; onClose: () => void; onChanged: () => void }) {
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
    // Read once, when the dialog is opened.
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
      setProblem(null);
      onChanged();
    } else {
      setProblem(answer.why);
    }
  };

  return (
    <Dialog labelledBy="inbox-title" onClose={onClose}>
      <div className="dialog-form">
        <h2 id="inbox-title">Inbox</h2>
        <p className="dialog-help">What was written to you on the board. Opening this reads it, as cf4 inbox does.</p>
        {messages === null && !problem ? <p className="dialog-note">Reading…</p> : null}
        {messages?.length === 0 ? <p className="dialog-note">Nothing new for you.</p> : null}
        {messages && messages.length > 0 ? <Messages messages={messages} answers={answers} sent={sent} onType={(id, text) => setAnswers((was) => ({ ...was, [id]: text }))} onAnswer={(message) => void reply(message)} /> : null}
        {problem ? (
          <p className="dialog-refusal" role="alert">
            {problem}
          </p>
        ) : null}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Close
          </button>
        </div>
      </div>
    </Dialog>
  );
}

/** The messages as strips: the number in the colour of its kind, who wrote it, and its text. */
export function Messages({
  messages,
  answers,
  sent,
  onType,
  onAnswer,
}: {
  messages: MessageView[];
  answers: Record<string, string>;
  sent: Record<string, boolean>;
  onType: (id: string, text: string) => void;
  onAnswer: (message: MessageView) => void;
}) {
  return (
    <ul className="strips">
      {messages.map((message) => (
        <li key={message.id} className="strip" data-kind={message.kind}>
          <div className="strip-line">
            <span className="strip-number">{message.id}</span>
            <span className="strip-title">{message.body}</span>
            <span className="strip-route">
              {message.kind} from {message.from}
              {message.taskId ? ` · ${message.taskId}` : ""}
            </span>
          </div>
          {message.kind === "question" ? (
            sent[message.id] ? (
              <div className="strip-answered">Answered.</div>
            ) : (
              <form
                className="strip-actions"
                onSubmit={(event) => {
                  event.preventDefault();
                  onAnswer(message);
                }}
              >
                <input aria-label={`Your answer to ${message.id}`} value={answers[message.id] ?? ""} onChange={(event) => onType(message.id, event.target.value)} placeholder="Your answer" />
                <button type="submit" className="primary-button" disabled={(answers[message.id] ?? "").trim() === ""}>
                  Answer
                </button>
              </form>
            )
          ) : null}
        </li>
      ))}
    </ul>
  );
}

/** A new task: written here, on the board at once; given to a worker now or later. */
export function NewTaskDialog({ bridge, board, onClose, onChanged }: { bridge: Bridge; board: BoardView; onClose: () => void; onChanged: () => void }) {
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

  return (
    <Dialog kind="settings" labelledBy="new-task-title" onClose={onClose}>
      <form
        className="dialog-form"
        onSubmit={(event) => {
          event.preventDefault();
          void add();
        }}
      >
        <h2 id="new-task-title">New task</h2>
        <p className="dialog-help">It is on the board at once. A task given to a worker gets a copy of the project of its own; one given to nobody waits in the backlog.</p>
        <label>
          Title
          <input autoFocus required value={title} onChange={(event) => setTitle(event.target.value)} autoComplete="off" />
        </label>
        <label>
          Brief
          <textarea value={brief} onChange={(event) => setBrief(event.target.value)} rows={8} placeholder="What is to be done, and how you will know it is" />
        </label>
        <label>
          Give it to
          <select value={seat} onChange={(event) => setSeat(event.target.value)}>
            <option value="">nobody yet (it waits in the backlog)</option>
            {workers.map((worker) => (
              <option key={worker.name} value={worker.name}>
                @{worker.name} · {harnessName(worker.harness)}
              </option>
            ))}
          </select>
        </label>
        {problem ? (
          <p className="dialog-refusal" role="alert">
            {problem}
          </p>
        ) : null}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary-button" disabled={busy || title.trim() === ""}>
            Put it on the board
          </button>
        </div>
      </form>
    </Dialog>
  );
}

/** The tasks of a crowded cell, newest first; one opens as from the board. */
export function StackDialog({ title, tasks, onOpen, onClose }: { title: string; tasks: TaskView[]; onOpen: (task: TaskView) => void; onClose: () => void }) {
  return (
    <Dialog labelledBy="stack-title" onClose={onClose}>
      <div className="dialog-form">
        <h2 id="stack-title">
          {tasks.length} tasks: {title}
        </h2>
        <ul className="cards stack-cards">
          {tasks.map((task) => (
            <li key={task.id}>
              <TaskCard task={task} onOpen={() => onOpen(task)} />
            </li>
          ))}
        </ul>
        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Close
          </button>
        </div>
      </div>
    </Dialog>
  );
}
