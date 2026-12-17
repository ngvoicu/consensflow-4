import { useRef, useState } from "react";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import type { InboxShown } from "../state/inboxRead";
import { type ApprovalReviews, PendingApprovalStrip, TaskCard } from "./Board";
import { useCardsNow } from "./hooks";
import { LinkifiedText } from "./markdown";
import { Dialog } from "./parts";
import { slotWaitCardWords } from "./words";

/**
 * InboxRead holds the one read, including messages marked read by opening the Inbox.
 * Open questions keep waiting on the board until the person answers or dismisses them.
 */
export function InboxDialog({
  bridge,
  shown,
  canDismiss = () => false,
  pendingApprovals = [],
  approvals,
  onSaid,
  onClose,
  onChanged,
}: {
  bridge: Bridge;
  shown: NonNullable<InboxShown>;
  canDismiss?: () => boolean;
  pendingApprovals?: MessageView[] | undefined;
  approvals?: ApprovalReviews | undefined;
  onSaid?: ((words: string) => void) | undefined;
  onClose: () => void;
  onChanged: () => void;
}) {
  const project = shown.project;
  const messages = shown.reading ? null : shown.messages;
  const couldNotRead = shown.reading ? null : shown.problem;

  return (
    <Dialog labelledBy="inbox-title" onClose={onClose}>
      <div className="dialog-form">
        <div className="dialog-header">
          <h2 id="inbox-title">Inbox</h2>
          <p className="dialog-help">
            Open questions stay here until you answer{canDismiss() ? " or dismiss" : ""} them. Other messages are marked as read.
          </p>
        </div>
        {pendingApprovals.length > 0 ? (
          <div className="inbox-approvals">
            <p className="dialog-help">
              <strong>Awaiting your approval ({pendingApprovals.length}):</strong> Counsel drafts to the Chief are held until you approve them.
            </p>
            <ul className="strips">
              {pendingApprovals.map((pending) => (
                <PendingApprovalStrip
                  key={`${project}:${pending.id}`}
                  bridge={bridge}
                  project={project}
                  message={pending}
                  approvals={approvals}
                  onChanged={onChanged}
                  onSaid={onSaid}
                />
              ))}
            </ul>
          </div>
        ) : null}
        {shown.reading ? <p className="dialog-note">Reading…</p> : null}
        {messages ? (
          <Messages
            key={project}
            bridge={bridge}
            project={project}
            messages={messages}
            canDismiss={canDismiss}
            hasApprovals={pendingApprovals.length > 0}
            onChanged={onChanged}
          />
        ) : null}
        {couldNotRead ? (
          <p className="dialog-refusal" role="alert">
            {couldNotRead}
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

/** Keep the rest of this read in place. Reading again would lose the notes already marked read. */
function Messages({
  bridge,
  project,
  messages,
  canDismiss,
  hasApprovals,
  onChanged,
}: {
  bridge: Bridge;
  project: string;
  messages: MessageView[];
  canDismiss: () => boolean;
  hasApprovals: boolean;
  onChanged: () => void;
}) {
  const [dismissed, setDismissed] = useState<Set<string>>(new Set());
  const visible = messages.filter((message) => !dismissed.has(message.id));
  if (visible.length === 0) {
    return hasApprovals ? null : <p className="dialog-note" role="status">Nothing new for you.</p>;
  }
  return (
    <ul className="strips inbox-messages">
      {visible.map((message) => (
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
          {message.kind === "question" && message.to === "you" && message.readAtMs === undefined && !message.withheld ? (
            <QuestionActions
              bridge={bridge}
              project={project}
              message={message}
              canDismiss={canDismiss}
              onDismiss={() => setDismissed((was) => new Set(was).add(message.id))}
              onChanged={onChanged}
            />
          ) : null}
        </li>
      ))}
    </ul>
  );
}

type QuestionAction = "answer" | "questionDismiss";

function QuestionActions({
  bridge,
  project,
  message,
  canDismiss,
  onDismiss,
  onChanged,
}: {
  bridge: Bridge;
  project: string;
  message: MessageView;
  canDismiss: () => boolean;
  onDismiss: () => void;
  onChanged: () => void;
}) {
  const [draft, setDraft] = useState("");
  const [problem, setProblem] = useState<string | null>(null);
  const [state, setState] = useState<QuestionAction | "answered" | null>(null);
  const submitting = useRef(false);
  const input = useRef<HTMLInputElement>(null);
  const body = draft.trim();

  const submit = async (action: QuestionAction) => {
    if (submitting.current || (action === "answer" ? !body : !canDismiss())) return;
    submitting.current = true;
    // Keep focus in this question while its buttons are disabled, including on failure.
    const field = input.current;
    if (field?.form?.contains(document.activeElement)) field.focus({ preventScroll: true });
    setState(action);
    setProblem(null);
    const result = await ask(
      bridge,
      project,
      action === "answer" ? { call: "answer", message_id: message.id, body } : { call: "questionDismiss", message_id: message.id },
    );
    if (!result.ok) {
      submitting.current = false;
      setState(null);
      setProblem(result.why);
      return;
    }
    // The form is going away. Move to the next question or Close unless the person moved on.
    if (field && field === document.activeElement) {
      const stops = Array.from(field.closest("dialog")?.querySelectorAll<HTMLElement>(".strip-actions input, .dialog-actions button") ?? []);
      stops[stops.indexOf(field) + 1]?.focus();
    }
    if (action === "answer") setState("answered");
    else onDismiss();
    onChanged();
  };

  if (state === "answered") return <div className="strip-answered" role="status">Answered.</div>;
  const busy = state !== null;
  const hint = `dismiss-${message.id}`;
  return (
    <form
      className="strip-actions"
      aria-busy={busy}
      onSubmit={(event) => {
        event.preventDefault();
        void submit("answer");
      }}
    >
      <input
        ref={input}
        aria-label={`Your answer to ${message.id}`}
        value={draft}
        readOnly={busy}
        onChange={(event) => setDraft(event.target.value)}
        placeholder="Your answer"
      />
      <button type="submit" className="primary-button" disabled={busy || !body}>
        {state === "answer" ? "Sending…" : "Answer"}
      </button>
      {canDismiss() ? (
        <>
          <button
            type="button"
            className="quiet-button"
            aria-label={`Dismiss question ${message.id}`}
            aria-describedby={hint}
            disabled={busy}
            onClick={() => void submit("questionDismiss")}
          >
            {state === "questionDismiss" ? "Dismissing…" : "Dismiss"}
          </button>
          <p className="dialog-help" id={hint}>Dismiss sends no reply{message.taskId ? ` and won’t resume ${message.taskId}` : ""}.</p>
        </>
      ) : null}
      {problem ? <p className="dialog-refusal" role="alert">{problem}</p> : null}
    </form>
  );
}

/** The tasks of a crowded cell, newest first; one opens as from the board. */
export function StackDialog({ title, tasks, members = [], onOpen, onClose }: {
  title: string;
  tasks: TaskView[];
  members?: readonly MemberView[];
  onOpen: (task: TaskView) => void;
  onClose: () => void;
}) {
  const nowMs = useCardsNow(members, tasks);
  return (
    <Dialog labelledBy="stack-title" onClose={onClose}>
      <div className="dialog-form">
        <h2 id="stack-title">
          {tasks.length} tasks: {title}
        </h2>
        <ul className="cards stack-cards">
          {tasks.map((task) => (
            <li key={task.id}>
              <TaskCard
                task={task}
                holder={task.state === "waiting" ? members.find((one) => one.name === task.assignee) : undefined}
                slotWait={slotWaitCardWords(task, members, nowMs)}
                nowMs={nowMs}
                onOpen={() => onOpen(task)}
              />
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
