import { useRef, useState } from "react";
import type { BoardView } from "../bindings/BoardView";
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
import { outlivesTasks, takesTasks } from "./roles";
import { reportedRound, routineDraftId } from "./routines";
import { restingCardWords, taskTerminals } from "./words";

export interface InboxMessageActionTargets {
  terminal: { member: string; taskId: string | null; primary: boolean } | null;
  taskId: string | null;
  /** The round of a routine whose report the board brings. */
  reportRound: number | null;
  /** The routine a Counsel drafted, as the board brings it. */
  draftedRoutine: number | null;
}

const CF4_SCREEN_REF = /\bcf4\s+screen\s+([A-Za-z0-9][A-Za-z0-9._-]*)(?:\s+(T-\d+))?\b/i;
const TERMINAL_ACTION_HINT = /\b(waiting for permission|waiting for input|waiting for an answer|open its terminal|answer it there|cf4\s+screen)\b/i;

function standingTerminal(member: MemberView): boolean {
  return outlivesTasks(member.role);
}

function resolveMemberTerminal(member: MemberView, preferredTaskId: string | null): { member: string; taskId: string | null } | null {
  const terminals = taskTerminals(member);
  if (preferredTaskId !== null && terminals.some((one) => one.task === preferredTaskId)) {
    return { member: member.name, taskId: preferredTaskId };
  }
  if (standingTerminal(member)) {
    return { member: member.name, taskId: null };
  }
  if (takesTasks(member.role) && preferredTaskId === null && terminals.length === 1 && terminals[0]) {
    return { member: member.name, taskId: terminals[0].task };
  }
  return null;
}

/**
 * Resolves direct Inbox card actions (`Show terminal`, `Open T-<n>`, `Open report`, `Open in Routines`) strictly against the shown
 * project's live board so buttons never point at stale/exited terminals or another project.
 */
export function inboxMessageActions(message: MessageView, project: string, board?: BoardView | null): InboxMessageActionTargets {
  if (!board || board.project.slug !== project) {
    return { terminal: null, taskId: null, reportRound: null, draftedRoutine: null };
  }
  const fromBoard = message.from === "board";
  const draftedRoutine = fromBoard ? routineDraftId(message.body) : null;
  if (draftedRoutine !== null) {
    return { terminal: null, taskId: null, reportRound: null, draftedRoutine };
  }
  const screenMatch = CF4_SCREEN_REF.exec(message.body);
  const screenMember = screenMatch?.[1] ?? null;
  const screenTask = screenMatch?.[2]?.toUpperCase() ?? null;
  const candidateTaskId = message.taskId ?? screenTask;
  const existingTask = candidateTaskId ? board.tasks.find((one) => one.id === candidateTaskId) : undefined;
  const taskId = existingTask ? existingTask.id : null;

  const candidateMembers: string[] = [];
  if (screenMember) {
    candidateMembers.push(screenMember);
  } else {
    if (existingTask?.assignee) {
      candidateMembers.push(existingTask.assignee);
    }
    if (message.from !== "board" && message.from !== "you" && !candidateMembers.includes(message.from)) {
      candidateMembers.push(message.from);
    }
  }

  let terminal: InboxMessageActionTargets["terminal"] = null;
  for (const name of candidateMembers) {
    const member = board.members.find((one) => one.name === name);
    if (!member) continue;
    const resolved = resolveMemberTerminal(member, candidateTaskId);
    if (resolved) {
      const primary = message.from === "board" && message.kind === "note" && TERMINAL_ACTION_HINT.test(message.body);
      terminal = { ...resolved, primary };
      break;
    }
  }

  return {
    terminal,
    taskId,
    reportRound: fromBoard ? reportedRound(message.body) : null,
    draftedRoutine: null,
  };
}

/**
 * InboxRead holds the one read, including messages marked read by opening the Inbox.
 * Open questions keep waiting on the board until the person answers or dismisses them.
 */
export function InboxDialog({
  bridge,
  shown,
  board = null,
  canDismiss = () => false,
  pendingApprovals = [],
  approvals,
  onSaid,
  onShowTerminal,
  onOpenTask,
  onOpenReport,
  onOpenRoutine,
  onClose,
  onChanged,
}: {
  bridge: Bridge;
  shown: NonNullable<InboxShown>;
  board?: BoardView | null | undefined;
  canDismiss?: () => boolean;
  pendingApprovals?: MessageView[] | undefined;
  approvals?: ApprovalReviews | undefined;
  onSaid?: ((words: string) => void) | undefined;
  onShowTerminal?: ((member: string, taskId: string | null) => void) | undefined;
  onOpenTask?: ((taskId: string) => void) | undefined;
  /** Shows the report of a routine's round; absent where the host keeps no routines. */
  onOpenReport?: ((round: number) => void) | undefined;
  /** Shows a routine among the project's; absent where the host keeps no routines. */
  onOpenRoutine?: ((id: number) => void) | undefined;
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
            board={board}
            messages={messages}
            canDismiss={canDismiss}
            hasApprovals={pendingApprovals.length > 0}
            onShowTerminal={onShowTerminal}
            onOpenTask={onOpenTask}
            onOpenReport={onOpenReport}
            onOpenRoutine={onOpenRoutine}
            onClose={onClose}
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
  board,
  messages,
  canDismiss,
  hasApprovals,
  onShowTerminal,
  onOpenTask,
  onOpenReport,
  onOpenRoutine,
  onClose,
  onChanged,
}: {
  bridge: Bridge;
  project: string;
  board?: BoardView | null | undefined;
  messages: MessageView[];
  canDismiss: () => boolean;
  hasApprovals: boolean;
  onShowTerminal?: ((member: string, taskId: string | null) => void) | undefined;
  onOpenTask?: ((taskId: string) => void) | undefined;
  /** Shows the report of a routine's round; absent where the host keeps no routines. */
  onOpenReport?: ((round: number) => void) | undefined;
  /** Shows a routine among the project's; absent where the host keeps no routines. */
  onOpenRoutine?: ((id: number) => void) | undefined;
  onClose: () => void;
  onChanged: () => void;
}) {
  const [dismissed, setDismissed] = useState<Set<string>>(new Set());
  const visible = messages.filter((message) => !dismissed.has(message.id));
  if (visible.length === 0) {
    return hasApprovals ? null : <p className="dialog-note" role="status">Nothing new for you.</p>;
  }
  return (
    <ul className="strips inbox-messages">
      {visible.map((message) => {
        const openQuestion = message.kind === "question" && message.to === "you" && message.readAtMs === undefined && !message.withheld;
        const targets = inboxMessageActions(message, project, board);
        const showTerm = targets.terminal && onShowTerminal ? targets.terminal : null;
        const showTask = targets.taskId && onOpenTask ? targets.taskId : null;
        const showReport = onOpenReport ? targets.reportRound : null;
        const showRoutine = onOpenRoutine ? targets.draftedRoutine : null;
        return (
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
            {openQuestion ? (
              <QuestionActions
                bridge={bridge}
                project={project}
                message={message}
                canDismiss={canDismiss}
                onDismiss={() => setDismissed((was) => new Set(was).add(message.id))}
                onChanged={onChanged}
              />
            ) : null}
            {showTerm || showTask || showReport !== null || showRoutine !== null ? (
              <div className="strip-actions">
                {showReport !== null ? (
                  <button
                    type="button"
                    className="quiet-button"
                    aria-label={`Open report of round ${showReport}`}
                    onClick={() => {
                      onClose();
                      onOpenReport?.(showReport);
                    }}
                  >
                    Open report
                  </button>
                ) : null}
                {showRoutine !== null ? (
                  <button
                    type="button"
                    className="quiet-button"
                    aria-label={`Open in Routines: draft #${showRoutine}`}
                    onClick={() => {
                      onClose();
                      onOpenRoutine?.(showRoutine);
                    }}
                  >
                    Open in Routines
                  </button>
                ) : null}
                {showTerm ? (
                  <button
                    type="button"
                    className={showTerm.primary && !openQuestion ? "primary-button" : "quiet-button"}
                    aria-label={
                      showTerm.taskId
                        ? `Show terminal for @${showTerm.member} on ${showTerm.taskId}`
                        : `Show terminal for @${showTerm.member}`
                    }
                    onClick={() => {
                      onClose();
                      onShowTerminal?.(showTerm.member, showTerm.taskId);
                    }}
                  >
                    Show terminal
                  </button>
                ) : null}
                {showTask ? (
                  <button
                    type="button"
                    className="quiet-button"
                    onClick={() => {
                      onClose();
                      onOpenTask?.(showTask);
                    }}
                  >
                    Open {showTask}
                  </button>
                ) : null}
              </div>
            ) : null}
          </li>
        );
      })}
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
                slotWait={restingCardWords(task, members, nowMs)}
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
