import { useEffect, useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { MemberRole } from "../bindings/MemberRole";
import type { MessageView } from "../bindings/MessageView";
import type { TaskView } from "../bindings/TaskView";
import type { Tier } from "../bindings/Tier";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import type { InboxShown } from "../state/inboxRead";
import { TaskCard } from "./Board";
import { Dialog } from "./parts";
import { roleWords, TAKING_ROLES, takesTasks, TIERS } from "./projectForms";
import { harnessName } from "./words";

/**
 * What waits for the person's approval (human approval required): each message one team member
 * wrote to another, with who wrote it to whom. Approved, it is brought; a task or an answer may
 * be declined, and its writer is told. Apart from a harness's own permission prompts, which are
 * answered in the member's terminal.
 */
export function ApprovalsDialog({ bridge, project, onClose, onChanged }: { bridge: Bridge; project: string; onClose: () => void; onChanged: () => void }) {
  const [waiting, setWaiting] = useState<MessageView[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const load = async () => {
    const answer = await ask(bridge, project, { call: "approvals" });
    if (answer.ok && answer.reply.reply === "approvals") {
      setWaiting(answer.reply.messages);
    } else if (!answer.ok) {
      setProblem(answer.why);
    }
  };
  useEffect(() => {
    void load();
    // Once, as it opens; each decision loads it again.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const decide = async (message: MessageView, call: "approve" | "decline") => {
    setBusy(true);
    setProblem(null);
    const answer = await ask(bridge, project, { call, message_id: message.id });
    setBusy(false);
    if (answer.ok) {
      onChanged();
      await load();
    } else {
      setProblem(answer.why);
    }
  };
  return (
    <Dialog labelledBy="approvals-title" onClose={onClose}>
      <div className="dialog-form">
        <h2 id="approvals-title">Waiting for your approval</h2>
        <p className="dialog-help">What one team member wrote to another, held until you approve it. A task or an answer can be declined: it is never brought, and its writer is told. A harness asking permission in its own terminal is answered there.</p>
        {waiting === null ? <p className="dialog-note">Reading…</p> : null}
        {waiting?.length === 0 ? <p className="dialog-note">Nothing waits for your approval.</p> : null}
        {waiting && waiting.length > 0 ? (
          <ul className="strips">
            {waiting.map((message) => (
              <li key={message.id} className="strip" data-kind={message.kind}>
                <div className="strip-line">
                  <span className="strip-number">{message.id}</span>
                  <span className="strip-title">
                    {message.kind} from @{message.from} to @{message.to}
                    {message.taskId ? ` · ${message.taskId}` : ""}
                  </span>
                </div>
                <p className="strip-body">{message.body}</p>
                <div className="strip-actions">
                  <button type="button" className="primary-button" disabled={busy} onClick={() => void decide(message, "approve")}>
                    Approve
                  </button>
                  {message.kind === "task" || message.kind === "answer" ? (
                    <button type="button" className="quiet-button" disabled={busy} onClick={() => void decide(message, "decline")}>
                      Decline
                    </button>
                  ) : null}
                </div>
              </li>
            ))}
          </ul>
        ) : null}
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

/**
 * What was written to the person on the board, as it was read (`InboxRead`): reading it
 * marks it read, as `cf4 inbox` does, so the read is done once, where its answer is never
 * dropped, and this only shows it.
 */
export function InboxDialog({ bridge, shown, onClose, onChanged }: { bridge: Bridge; shown: NonNullable<InboxShown>; onClose: () => void; onChanged: () => void }) {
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
        {shown.reading ? <p className="dialog-note">Reading…</p> : null}
        {messages?.length === 0 ? <p className="dialog-note">Nothing new for you.</p> : null}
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

/** The roles and tiers the team has, of members that take tasks: the most critical first, by role. */
export function routesOf(board: BoardView): Array<{ role: MemberRole; tier: Tier }> {
  const seen = new Map<string, { role: MemberRole; tier: Tier }>();
  for (const one of board.members) {
    if (one.tier && takesTasks(one.role)) {
      seen.set(`${one.role}:${one.tier}`, { role: one.role, tier: one.tier });
    }
  }
  const at = (route: { role: MemberRole; tier: Tier }) => TAKING_ROLES.findIndex((one) => one.role === route.role) * 4 + TIERS.indexOf(route.tier);
  return [...seen.values()].sort((a, b) => at(a) - at(b));
}

/** A new task: written here, on the board at once; given to a worker now or later. */
export function NewTaskDialog({ bridge, board, onClose, onChanged }: { bridge: Bridge; board: BoardView; onClose: () => void; onChanged: () => void }) {
  const [title, setTitle] = useState("");
  const [brief, setBrief] = useState("");
  const [member, setMember] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  // Who a task may be given to: a member by name (a lead for a feature of its own), or the role
  // and tier of those the team has, of whom the board gives it to a free one.
  const workers = board.members.filter((one) => one.role !== "chief");
  const routes = routesOf(board);

  const add = async () => {
    setBusy(true);
    setProblem(null);
    const route = member.startsWith("route:") ? member.slice("route:".length).split(":") : null;
    const answer = await ask(
      bridge,
      board.project.slug,
      route
        ? { call: "taskNew", title: title.trim(), brief: brief.trim(), assignee: null, role: route[0] as MemberRole, tier: route[1] as Tier }
        : { call: "taskNew", title: title.trim(), brief: brief.trim(), assignee: member || null, tier: null, role: null },
    );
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
        <p className="dialog-help">It is on the board at once, and its member works in the project's own folder. Given by role and tier, the board gives it to a free member of them, or it waits in their line; given to nobody, it waits in the backlog.</p>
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
          <select value={member} onChange={(event) => setMember(event.target.value)}>
            <option value="">nobody yet (it waits in the backlog)</option>
            {routes.length > 0 ? (
              <optgroup label="By role and tier: the board picks a free one">
                {routes.map(({ role, tier }) => (
                  <option key={`${role}:${tier}`} value={`route:${role}:${tier}`}>
                    a {tier} {role}
                  </option>
                ))}
              </optgroup>
            ) : null}
            <optgroup label="By name">
              {workers.map((worker) => (
                <option key={worker.name} value={worker.name}>
                  @{worker.name} · {roleWords(worker)} · {harnessName(worker.harness)}
                </option>
              ))}
            </optgroup>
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
