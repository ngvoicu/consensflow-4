import { useState } from "react";
import type { MessageView } from "../bindings/MessageView";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import type { InboxShown } from "../state/inboxRead";
import { PendingApprovalStrip, TaskCard } from "./Board";
import { LinkifiedText } from "./markdown";
import { Dialog } from "./parts";

/**
 * What was written to the person on the board, as it was read (`InboxRead`): reading it
 * marks it read, as `cf4 inbox` does, so the read is done once, where its answer is never
 * dropped, and this only shows it.
 */
export function InboxDialog({
  bridge,
  shown,
  pendingApprovals = [],
  onSaid,
  onClose,
  onChanged,
}: {
  bridge: Bridge;
  shown: NonNullable<InboxShown>;
  pendingApprovals?: MessageView[] | undefined;
  onSaid?: ((words: string) => void) | undefined;
  onClose: () => void;
  onChanged: () => void;
}) {
  const project = shown.project;
  const messages = shown.reading ? null : shown.messages;
  const [problem, setProblem] = useState<string | null>(null);
  const [answers, setAnswers] = useState<Record<string, string>>({});
  const [sent, setSent] = useState<Record<string, boolean>>({});
  const couldNotRead = shown.reading ? null : shown.problem;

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
        {pendingApprovals.length > 0 ? (
          <div className="inbox-approvals">
            <p className="dialog-help">
              <strong>Awaiting your approval ({pendingApprovals.length}):</strong> Counsel drafts to Chief or leads are held until you approve them.
            </p>
            <ul className="strips">
              {pendingApprovals.map((pending) => (
                <PendingApprovalStrip
                  key={pending.id}
                  bridge={bridge}
                  project={project}
                  message={pending}
                  onChanged={onChanged}
                  onSaid={onSaid}
                />
              ))}
            </ul>
          </div>
        ) : null}
        {shown.reading ? <p className="dialog-note">Reading…</p> : null}
        {messages?.length === 0 && pendingApprovals.length === 0 ? <p className="dialog-note">Nothing new for you.</p> : null}
        {messages && messages.length > 0 ? <Messages messages={messages} answers={answers} sent={sent} onType={(id, text) => setAnswers((was) => ({ ...was, [id]: text }))} onAnswer={(message) => void reply(message)} /> : null}
        {(problem ?? couldNotRead) ? (
          <p className="dialog-refusal" role="alert">
            {problem ?? couldNotRead}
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
            <span className="strip-title">
              <LinkifiedText text={message.body} />
            </span>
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
