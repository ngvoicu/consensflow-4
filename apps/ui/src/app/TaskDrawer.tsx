import { Fragment, memo, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { MessageView } from "../bindings/MessageView";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { finishedTaskKeepReason } from "./Board";
import { Words } from "./Cooldowns";
import { DELIVERY_LABELS, deliveryStatusOf, formatLocalTime, formatUtcTime, KIND_LABELS, UNKNOWN_TIME, useBoardLog } from "./boardMessages";
import { HistoryDialog } from "./dialogs/HistoryDialog";
import { deliveryStatusTitle, LoadOlderMessages } from "./dialogs/TeamInboxDialog";
import { useCooldownNow } from "./hooks";
import { keep, kept } from "./layout";
import { SafeMarkdown } from "./markdown";
import { Icon, OutcomeBadge, Problem } from "./parts";
import { roleName, ROUTED_AS_ADVISOR_TIP, routedAs } from "./projectForms";
import { takesTasks } from "./roles";
import {
  acceptedAs, columnOf, coverageWords, harnessName, heldByRulesConflict, heldNeeds, restingSlotWords, RULES_CONFLICT_DETAIL, satisfiesNeed, shortfall,
  stateWords, taskRefusalWords, taskTerminals,
} from "./words";

/** Where the drawer's wide-or-not choice is kept between tasks and runs of the window. */
const WIDE_KEY = "drawer.wide";
const WIDEN_ICON = ["M3 12h18", "M7 8l-4 4 4 4", "M17 8l4 4-4 4"] as const;
const NARROW_ICON = ["M2 12h7", "M6 9l3 3-3 3", "M22 12h-7", "M18 9l-3 3 3 3"] as const;

/** A message longer than this (in characters or lines) is folded in the thread until asked for. */
export const FOLD_CHARS = 1200;
export const FOLD_LINES = 16;
export function isLongMessage(body: string): boolean {
  return body.length > FOLD_CHARS || body.split("\n").length > FOLD_LINES;
}

/** Also covers tasks opened from a stack, where the board shows only the count. */
function RestingSlot({ task, board }: { task: TaskView; board: BoardView }) {
  // A clock time, so nothing counts down: drawn again once, as the slot's pause ends.
  const nowMs = useCooldownNow(board.members, [task]);
  const wait = restingSlotWords(task, board.members, nowMs);
  return wait ? (
    <span className="card-resting">
      {wait.map((line, index) => (
        <span key={index}>
          {index ? "\n" : null}
          <Words parts={line} />
        </span>
      ))}
    </span>
  ) : null;
}

/** The title and actions stay in view while the task scrolls from the brief through to the result. */
export function TaskDrawer({
  bridge,
  board,
  task,
  onShowTerminal,
  onSaid,
  onClose,
  onChanged,
  onOpenTask,
  onOpenTeamInbox,
  onOpenGlobalRules,
}: {
  bridge: Bridge;
  board: BoardView;
  task: TaskView;
  /** Brings a terminal into view in the dock: the task's own (`task` its id), or a standing member's (`null`). */
  onShowTerminal?: ((member: string, task: string | null) => void) | undefined;
  onSaid?: ((words: string) => void) | undefined;
  onClose: () => void;
  onChanged: () => void;
  onOpenTask?: ((taskId: string) => void) | undefined;
  /** Opens the Team inbox narrowed to this task. */
  onOpenTeamInbox?: ((taskId: string) => void) | undefined;
  /** Opens Settings on Global rules, where a rules conflict that holds this task is resolved. */
  onOpenGlobalRules?: (() => void) | undefined;
}) {
  const project = board.project.slug;
  const [busy, setBusy] = useState(false);
  // One question at a time, in the place of the button that asks it: cancel it, or delete it.
  const [confirming, setConfirming] = useState<"cancel" | "delete" | null>(null);
  // The board said it is cancelled: nothing is left to cancel here until the board is read again
  // (a second press would only be refused). From then on the board's tasks alone say what can be.
  const [cancelledHere, setCancelledHere] = useState(false);
  useEffect(() => {
    setCancelledHere(false);
  }, [board.change]);
  const [said, setSaid] = useState<string[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [note, setNote] = useState("");
  // Human-assignable members: task-taking primaries only (Chief assigns features to Leads).
  const workers = board.members.filter((m) => takesTasks(m.role) && m.backupOf === null);
  const [pickedMember, setMember] = useState(workers[0]?.name ?? "");
  const member = workers.some((w) => w.name === pickedMember) ? pickedMember : (workers[0]?.name ?? "");
  const holder = board.members.find((one) => one.name === task.assignee);
  const isTerminal = columnOf(task.state) === "finished";
  // The refused attempt it carries, as the host recorded it. Only a task the host marks held
  // (or whose move was blocked) can be given to another member; never one stopped by a rate limit.
  const refusal = taskRefusalWords(task, Date.now());
  const canGive = refusal?.canGive === true && !isTerminal && task.assignee !== null;
  const others = workers.filter((one) => one.name !== task.assignee && one.name !== task.refusal?.member);
  const [pickedOther, setOther] = useState("");
  const other = others.some((one) => one.name === pickedOther) ? pickedOther : (others[0]?.name ?? "");
  const keepReason = isTerminal ? finishedTaskKeepReason(task, board.tasks) : null;
  // A feature's subtasks still open are cancelled with it; one a lead holds is a feature of its
  // own and stays, as the board has it. A feature cancelled earlier may have left some open:
  // those alone can still be cancelled from it.
  const leadHolds = (other: TaskView) => other.assigneeRole === "lead" || board.members.some((one) => one.name === other.assignee && one.role === "lead");
  const openSubtasks = board.tasks
    .filter((other) => other.parentFeatureId === task.id && columnOf(other.state) !== "finished" && !leadHolds(other))
    .map((other) => other.id)
    .sort((a, b) => taskNumber(a) - taskNumber(b));
  const leftovers = task.state === "cancelled" && openSubtasks.length > 0;
  const canCancel = !cancelledHere && (!isTerminal || leftovers);
  const subtaskWords = openSubtasks.length === 1 ? "open subtask" : "open subtasks";
  // What is open, as the board stands now: a question no longer true is not left on show, and is
  // dropped, so that it does not open again by itself once the board makes it true again.
  const asking = confirming === "cancel" && canCancel ? "cancel" : confirming === "delete" && isTerminal ? "delete" : null;
  useEffect(() => {
    if (confirming !== null && asking === null) {
      setConfirming(null);
    }
  }, [confirming, asking]);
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
  // A held task's move is told as the board answered it: moved, in line, or what still keeps it.
  const give = (to: string) =>
    run({ call: "taskAssign", task_id: task.id, member: to }, (reply) => {
      if (reply.reply !== "task") {
        return;
      }
      const now = reply.task;
      if (now.assignee === to) {
        setSaid([now.state === "lined" ? `${now.id} waits in @${to}'s line.` : `${now.id} moved to @${to}.`]);
      } else {
        const kept = now.refusal?.coverage;
        setProblem(kept ? `${coverageWords(kept, now.id)}.` : `${now.id} was not moved to @${to}${now.assignee ? ` and is with @${now.assignee}` : ""}.`);
      }
    });
  // What was cancelled is told as the board answered it, not as it was counted here.
  const cancel = () =>
    run({ call: "taskCancel", task_id: task.id }, (reply) => {
      if (reply.reply === "taskCancelled") {
        setConfirming(null);
        setCancelledHere(true);
        onSaid?.(cancelledAs(reply.task.id, reply.cascaded ?? [], reply.already_cancelled === true));
      }
    });

  // Which terminal "Show terminal" brings up: the task's own while its holder has one, else a
  // standing member's own (the Chief's, a counsel's, a primary lead's), as the board's row does.
  const standing = holder !== undefined && (holder.role === "chief" || holder.role === "counsel" || (holder.role === "lead" && holder.backupOf === null));
  const ownTerminal = holder !== undefined && taskTerminals(holder).some((terminal) => terminal.task === task.id);
  const terminalOf: string | null | undefined = holder && onShowTerminal ? (ownTerminal ? task.id : standing ? null : undefined) : undefined;

  // Its holder's saved conversation, over the drawer; the keyboard comes back to its button.
  const [readingHistory, setReadingHistory] = useState(false);
  const historyButton = useRef<HTMLButtonElement>(null);
  const wasReading = useRef(false);
  useEffect(() => {
    if (wasReading.current && !readingHistory) {
      historyButton.current?.focus({ preventScroll: true });
    }
    wasReading.current = readingHistory;
  }, [readingHistory]);

  const [wide, setWide] = useState(() => kept(WIDE_KEY) === "true");
  const toggleWide = () => {
    const next = !wide;
    setWide(next);
    keep(WIDE_KEY, String(next));
  };

  // Only logPage reads the discussion. Opening a task never marks a message read.
  const log = useBoardLog(bridge, project, board.change, { taskId: task.id });
  const thread = useMemo(() => discussionMessages(log.messages ?? [], task, log.hasMore), [log.messages, task, log.hasMore]);
  const days = useMemo(() => byLocalDay(thread), [thread]);
  const loaded = log.messages !== null;
  const showDiscussion = !loaded || !!log.problem || log.hasMore || thread.length > 0;
  const pending = thread.filter((message) => deliveryStatusOf(message) === "pending").length;
  const unread = thread.filter((message) => deliveryStatusOf(message) === "unread").length;
  const unreached = thread.filter((message) => deliveryStatusOf(message) === "unreached").length;
  const counsels = useMemo(
    () => board.members.filter((m) => m.role === "counsel" && m.backupOf === null),
    [board.members],
  );
  const inboxLink = onOpenTeamInbox ? (
    <button type="button" className="quiet-button drawer-section-link" onClick={() => onOpenTeamInbox(task.id)}>
      Open in Team inbox
    </button>
  ) : null;

  // Open at the brief. Only follow new messages once the reader scrolls to the end.
  const body = useRef<HTMLDivElement>(null);
  const pinned = useRef(false);
  const newest = log.messages?.at(-1)?.id;
  useLayoutEffect(() => {
    if (pinned.current && body.current) body.current.scrollTop = body.current.scrollHeight;
  }, [newest]);

  const [unfolded, setUnfolded] = useState<ReadonlySet<string>>(() => new Set());
  const toggleFold = useCallback((id: string) => {
    pinned.current = false;
    setUnfolded((was) => {
      const next = new Set(was);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const stands = stateWords(task, holder);
  const routeOrigin = routedAs(task.routed);
  const outcome = shortfall(task);
  // Before dispatch alone: the needs the host says no waiting will meet.
  const held = task.state === "backlog" || task.state === "lined" ? heldNeeds(task) : [];
  // It takes the keyboard as it opens: Esc closes it, and Tab goes to its buttons.
  const drawer = useRef<HTMLElement>(null);
  useEffect(() => {
    drawer.current?.focus({ preventScroll: true });
  }, []);
  // Whether the keyboard is in the drawer, looked at before this render changes the page.
  const hadKeyboard = drawer.current?.contains(document.activeElement) ?? false;
  // A question takes the keyboard to its way out as it opens, and gives it back to the button
  // that asked when that button is there again.
  const keepButton = useRef<HTMLButtonElement>(null);
  const cancelButton = useRef<HTMLButtonElement>(null);
  const deleteButton = useRef<HTMLButtonElement>(null);
  const wasAsking = useRef<typeof asking>(null);
  useEffect(() => {
    const was = wasAsking.current;
    wasAsking.current = asking;
    if (asking) {
      keepButton.current?.focus({ preventScroll: true });
    } else if (was) {
      (was === "cancel" ? cancelButton.current : deleteButton.current)?.focus({ preventScroll: true });
    }
  }, [asking]);
  // The keyboard stays in the drawer when what held it goes (a button the board's change took
  // away, a question answered), so Esc goes on closing it. Only what this render dropped is
  // picked up: a keyboard the person took elsewhere, or to nothing, is left where it is.
  useEffect(() => {
    if (hadKeyboard && document.activeElement === document.body) {
      drawer.current?.focus({ preventScroll: true });
    }
  });
  return (
    <>
      <aside
        className="drawer"
        ref={drawer}
        tabIndex={-1}
        data-state={task.state}
        data-wide={wide ? "true" : undefined}
        aria-label={`Task ${task.id}`}
        onKeyDown={(event) => {
          if (event.key === "Escape" && !event.defaultPrevented) {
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
            <button type="button" className="icon-button drawer-width" aria-pressed={wide} data-tip={wide ? "Restore width" : "Widen"} onClick={toggleWide}>
              <Icon paths={wide ? NARROW_ICON : WIDEN_ICON} />
              <span className="visually-hidden">Wide view</span>
            </button>
            <button type="button" className="quiet-button" onClick={onClose}>
              Close
            </button>
          </div>
          <p className="drawer-meta">
            {stands}
            {outcome ? " " : null}
            <OutcomeBadge outcome={outcome} /> · {holder ? `assigned to @${holder.name} (${harnessName(holder.harness)})` : task.assignee ? `assigned to @${task.assignee}` : "unassigned"}
            {routeOrigin ? (
              <>
                {" · "}
                <span className="drawer-route-origin" title={ROUTED_AS_ADVISOR_TIP}>
                  {routeOrigin}
                </span>
              </>
            ) : null}
            {task.state === "lined" && task.slotWait?.reason === "resting" ? <RestingSlot task={task} board={board} /> : null}
          </p>
          {heldByRulesConflict(task) ? (
            <p className="drawer-held" data-wait="rulesConflict">
              {RULES_CONFLICT_DETAIL}
              {onOpenGlobalRules ? (
                <>
                  {" "}
                  <button type="button" className="link-button" onClick={onOpenGlobalRules}>
                    Open Global rules
                  </button>
                </>
              ) : null}
            </p>
          ) : null}
          {held.length > 0 ? (
            <p className="drawer-held">
              Cannot start while it needs {held.join(", ")}: edit its needs with <code>cf4 task edit {task.id} --needs</code>, or cancel it.
            </p>
          ) : null}
          {refusal ? (
            <p className="drawer-refusal" data-tone={refusal.onHold ? "hold" : "neutral"}>
              {refusal.detail.map((line, index) => (
                <Fragment key={index}>
                  {/* A space between the lines: each is a line of its own on screen, and separate words when read or copied. */}
                  {index ? " " : null}
                  <span>
                    <Words parts={line} />
                  </span>
                </Fragment>
              ))}
            </p>
          ) : null}

          {holder ? (
            <div className="drawer-actions" data-actions="views">
              {terminalOf !== undefined && onShowTerminal ? (
                <button
                  type="button"
                  className="quiet-button"
                  title={terminalOf !== null ? `${task.id}'s own terminal, where @${holder.name} works on it` : `@${holder.name}'s own terminal`}
                  onClick={() => {
                    onShowTerminal(holder.name, terminalOf);
                    onClose();
                  }}
                >
                  Show terminal
                </button>
              ) : null}
              <button type="button" className="quiet-button" ref={historyButton} title={`Read @${holder.name}'s saved conversation history`} onClick={() => setReadingHistory(true)}>
                History
              </button>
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

          {canGive ? (
            <div className="drawer-actions" data-give="held">
              {others.length > 0 ? (
                <>
                  <select aria-label={`Give ${task.id} to`} value={other} onChange={(event) => setOther(event.target.value)}>
                    {others.map((worker) => (
                      <option key={worker.name} value={worker.name}>
                        @{worker.name} · {harnessName(worker.harness)}
                      </option>
                    ))}
                  </select>
                  <button type="button" className="primary-button" disabled={busy || !other} onClick={() => void give(other)}>
                    Give {task.id} to @{other}
                  </button>
                  <span className="drawer-hint">
                    {task.id} keeps its number, coordinator, history and answers. It moves only once @{task.assignee}'s terminal is confirmed stopped.
                  </span>
                </>
              ) : (
                <span className="drawer-hint">No other member can take {task.id}. Hire one in Project settings, or try @{task.assignee} again.</span>
              )}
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

          {canCancel && asking !== "delete" ? (
            <div className="drawer-actions" data-cancel={asking === "cancel" ? "confirm" : "ready"}>
              {asking === "cancel" ? (
                <>
                  <span className="drawer-hint">
                    {leftovers
                      ? `Cancel the ${openSubtasks.length} ${subtaskWords} left under ${task.id} (${openSubtasks.join(", ")})?`
                      : openSubtasks.length > 0
                        ? `Cancel ${task.id} and ${openSubtasks.length} ${subtaskWords} (${openSubtasks.join(", ")})?`
                        : `Cancel ${task.id}?`}{" "}
                    It cannot be undone. Files in the project's folder stay untouched.
                  </span>
                  <button type="button" className="danger-button" disabled={busy} onClick={() => void cancel()}>
                    {busy ? "Cancelling…" : "Confirm cancel"}
                  </button>
                  <button type="button" className="quiet-button" ref={keepButton} disabled={busy} onClick={() => setConfirming(null)}>
                    {leftovers ? (openSubtasks.length === 1 ? "Keep subtask" : "Keep subtasks") : "Keep task"}
                  </button>
                </>
              ) : (
                <button type="button" className="quiet-button" ref={cancelButton} disabled={busy} onClick={() => setConfirming("cancel")}>
                  {leftovers ? `Cancel ${openSubtasks.length} ${subtaskWords}` : "Cancel task"}
                </button>
              )}
            </div>
          ) : null}

          {isTerminal && asking !== "cancel" ? (
            <div className="drawer-actions" data-delete={asking === "delete" ? "confirm" : "ready"}>
              {asking === "delete" ? (
                <>
                  <span className="drawer-hint">
                    Delete {task.id} from the board? You won't be able to inspect {task.id} with <code>task_show</code> or continue it with <code>after</code>.
                    Files on disk and conversation history stay untouched.
                  </span>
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
                  <button type="button" className="quiet-button" ref={keepButton} disabled={busy} onClick={() => setConfirming(null)}>
                    Keep task
                  </button>
                </>
              ) : (
                <>
                  {keepReason ? <span className="drawer-hint">Cannot delete yet: {keepReason}.</span> : null}
                  <button type="button" className="danger-button" ref={deleteButton} disabled={busy || keepReason !== null} onClick={() => setConfirming("delete")}>
                    Delete task
                  </button>
                </>
              )}
            </div>
          ) : null}

          {said ? <pre className="drawer-said">{said.join("\n")}</pre> : null}
          {problem ? <Problem>{problem}</Problem> : null}
        </div>

        <div
          className="drawer-body"
          role="region"
          aria-label={`${task.id} details`}
          tabIndex={0}
          ref={body}
          onScroll={({ currentTarget }) => {
            pinned.current = currentTarget.scrollHeight - currentTarget.scrollTop - currentTarget.clientHeight < 48;
          }}
        >
          <TaskRelations task={task} tasks={board.tasks} onOpenTask={onOpenTask} />
          <section className="drawer-section" data-section="brief">
            <div className="drawer-section-bar">
              <h3 className="drawer-section-head">Brief</h3>
              {!showDiscussion ? inboxLink : null}
            </div>
            <div className="drawer-text drawer-markdown">
              <SafeMarkdown text={task.brief || task.title} />
            </div>
          </section>

          {showDiscussion ? (
            <section className="drawer-thread" data-section="discussion" aria-busy={log.loading}>
              <div className="drawer-section-bar">
                <h3 className="drawer-section-head">Discussion</h3>
                {thread.length > 0 ? (
                  <span className="thread-bar-hint">
                    <span className="thread-count">
                      {thread.length}{log.hasMore ? "+" : ""} {thread.length === 1 && !log.hasMore ? "message" : "messages"}
                    </span>{" "}
                    · local time
                    {pending > 0 ? <span data-tone="pending"> · {pending} pending approval</span> : null}
                    {unread > 0 ? <span data-tone="unread"> · {unread} unread</span> : null}
                    {unreached > 0 ? <span data-tone="unreached"> · {unreached} unreached</span> : null}
                  </span>
                ) : null}
                {inboxLink}
              </div>
              {log.problem ? (
                <div className="drawer-thread-problem" role="alert">
                  <span>{loaded ? `Could not refresh the messages: ${log.problem}` : `Could not read the messages: ${log.problem}`}</span>
                  <button type="button" className="quiet-button" disabled={log.loading} onClick={log.refresh}>
                    Try again
                  </button>
                </div>
              ) : !loaded ? (
                <p className="drawer-hint">Reading messages…</p>
              ) : null}
              {log.hasMore ? <LoadOlderMessages log={log} label="Load earlier messages" at="top" /> : null}
              {days.map((group, at) => (
                <section key={`${at}:${group.day}`} className="thread-day" aria-label={dayWords(group.day)}>
                  <h4 className="thread-day-head">
                    <span>{dayWords(group.day)}</span>
                  </h4>
                  <ol className="thread">
                    {group.messages.map((message) => (
                      <ThreadEntry key={message.id} message={message} assignee={task.assignee} unfolded={unfolded.has(message.id)} onFold={toggleFold} />
                    ))}
                  </ol>
                </section>
              ))}
            </section>
          ) : null}

          {task.result ? (
            <section className="drawer-section" data-section="result">
              <h3 className="drawer-section-head">Result</h3>
              <div className="drawer-text drawer-markdown">
                <SafeMarkdown text={task.result} />
              </div>
            </section>
          ) : null}

          {task.checked ? (
            <section className="drawer-section" data-section="checked">
              <h3 className="drawer-section-head">{stands}: what was verified</h3>
              <div className="drawer-text drawer-markdown">
                <SafeMarkdown text={task.checked.what} />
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
      {/* Beside the drawer, not in it: Esc in the History dialog closes the dialog alone. */}
      {readingHistory && holder ? <HistoryDialog bridge={bridge} project={project} member={holder} counsels={counsels} onClose={() => setReadingHistory(false)} /> : null}
    </>
  );
}

/** A missing task still explains a need, but has no drawer to open. */
function TaskRelations({ task, tasks, onOpenTask }: {
  task: TaskView;
  tasks: readonly TaskView[];
  onOpenTask: ((id: string) => void) | undefined;
}) {
  const byId = useMemo(() => new Map(tasks.map((other) => [other.id, other])), [tasks]);
  const dependents = tasks.filter((other) => columnOf(other.state) !== "finished" && other.needs?.includes(task.id));
  const groups = [
    { label: "Needs", ids: [...new Set(task.needs)], prerequisite: true },
    { label: satisfiesNeed(task) ? "Needed by" : "Blocks", ids: dependents.map((other) => other.id) },
    { label: "Continues", ids: task.continueFrom ? [task.continueFrom] : [] },
    { label: "Part of", ids: task.parentFeatureId ? [task.parentFeatureId] : [] },
  ].filter((group) => group.ids.length > 0);
  if (groups.length === 0) return null;

  return (
    <dl className="drawer-relations" data-section="relations" aria-label="Related tasks">
      {groups.map(({ label, ids, prerequisite }) => (
        <div key={label}>
          <dt>{label}</dt>
          {ids.map((id) => {
            const linked = byId.get(id);
            const short = shortfall(linked);
            const state = `${linked?.state === "lined" ? "queued" : linked?.state ?? "not on board"}${short ? ` · ${short}` : ""}`;
            const met = satisfiesNeed(linked);
            return (
              <dd key={id}>
                {linked && onOpenTask ? (
                  <button type="button" className="board-message-task" title={`Open ${id} · ${linked.title}`} onClick={() => onOpenTask(id)}>
                    {id}
                  </button>
                ) : (
                  <span className="board-message-task" data-gone={!linked || undefined}>{id}</span>
                )}
                <span className="relation-title">{linked?.title}</span>
                <span className="relation-state" data-met={prerequisite ? met : undefined} data-state={linked?.state} data-outcome={short ?? undefined}>
                  {state}{prerequisite ? (met ? " · satisfied" : " · unmet") : null}
                </span>
              </dd>
            );
          })}
        </div>
      ))}
    </dl>
  );
}

/** A task's number, to list tasks in their order as the board does. */
const taskNumber = (id: string) => Number(id.replace(/^T-/i, "")) || 0;

/**
 * What a cancel did, as the board answered it: the task, and with it its subtasks left open
 * (`cascaded`); `before` when it was cancelled earlier and only those were cancelled now.
 */
function cancelledAs(id: string, cascaded: readonly string[], before: boolean): string {
  if (cascaded.length === 0) return `Cancelled ${id}.`;
  const subtasks = cascaded.length === 1 ? "subtask" : "subtasks";
  const named = cascaded.join(", ");
  return before ? `Cancelled the ${subtasks} left under ${id}: ${named}.` : `Cancelled ${id} and its ${subtasks} ${named}.`;
}

/**
 * Only the first assignment and last report can repeat the sections around the discussion.
 * A partial page may start with a reassignment. A task sent back still holds its prior result.
 */
function discussionMessages(messages: readonly MessageView[], task: TaskView, hasMore: boolean): MessageView[] {
  const thread = messages.filter((message) => message.taskId === task.id);
  const instructionOrReport = (message: MessageView) => message.kind === "task" || message.kind === "result";
  const first = hasMore ? undefined : thread.find(instructionOrReport);
  const last = thread.findLast(instructionOrReport);

  // Match plain text or the board's exact wrappers (cf-engine/src/text/bodies.rs).
  // Extra instructions, handover notes or a different result must stay in the thread.
  return thread.filter((message) => {
    const { body, from } = message;
    if (message === first && message.kind === "task") {
      const assignment = `${task.id}: ${task.title}${task.brief.trim() ? `\n\n${task.brief}` : ""}`;
      return body !== (task.brief || task.title) && body !== assignment;
    }
    if (message === last && message.kind === "result" && task.result) {
      if (body === task.result || body === `${task.id} is done: ${task.result}`) return false;
      const feature =
        `${task.id} is finished by its lead, ${from}: ${task.result}\n\n` +
        `This is the feature's one result; ${from} is free for its next feature. If you find a defect and send it back, ${from} fixes it alongside its current work.`;
      return body !== feature;
    }
    return true;
  });
}

/** Messages in runs of the same local day, in their order; a time that cannot be placed is a day of its own. */
function byLocalDay(messages: readonly MessageView[]): Array<{ day: string; messages: MessageView[] }> {
  const days: Array<{ day: string; messages: MessageView[] }> = [];
  for (const message of messages) {
    const day = localDayOf(message.createdAtMs);
    const last = days.at(-1);
    if (last && last.day === day) last.messages.push(message);
    else days.push({ day, messages: [message] });
  }
  return days;
}

/** `YYYY-MM-DD` in local time, or {@link UNKNOWN_TIME}. */
function localDayOf(ms: number): string {
  const local = formatLocalTime(ms);
  return local === UNKNOWN_TIME ? UNKNOWN_TIME : local.slice(0, 10);
}

const WEEKDAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/** A day's heading in the thread: Today, Yesterday, or its weekday and date. */
export function dayWords(day: string, now: number = Date.now()): string {
  if (day === UNKNOWN_TIME) return "Unknown day";
  if (day === localDayOf(now)) return `Today · ${day}`;
  const yesterday = new Date(now);
  yesterday.setDate(yesterday.getDate() - 1);
  if (day === localDayOf(yesterday.getTime())) return `Yesterday · ${day}`;
  const [year, month, date] = day.split("-").map(Number);
  const weekday = WEEKDAYS[new Date(year ?? 0, (month ?? 1) - 1, date ?? 1).getDay()];
  return weekday ? `${weekday} · ${day}` : day;
}

/** "Sent …" and "Read …" for a message's time: local first, then UTC. */
function whenWords(ms: number): string {
  const local = formatLocalTime(ms);
  return local === UNKNOWN_TIME ? "at an unknown time" : `${local} local · ${formatUtcTime(ms)} UTC`;
}

type SpeakerKind = "assignee" | "chief" | "lead" | "counsel" | "member" | "you" | "board";

/** Who wrote a message, as the thread shows them: the task's holder stands apart from those who coordinate it. */
function speakerOf(message: MessageView, assignee: string | null): { kind: SpeakerKind; name: string; role: string | null; mark: string } {
  if (message.from === "you") return { kind: "you", name: "You", role: null, mark: "You" };
  if (message.from === "board") return { kind: "board", name: "Board", role: null, mark: "B" };
  const role = message.fromRole ? roleName(message.fromRole) : null;
  const kind: SpeakerKind =
    message.from === assignee ? "assignee" : message.fromRole === "chief" ? "chief" : message.fromRole === "lead" ? "lead" : message.fromRole === "counsel" ? "counsel" : "member";
  const digits = /\d+$/.exec(message.from)?.[0] ?? "";
  const mark = `${message.from.charAt(0).toUpperCase()}${digits.slice(0, 2)}`;
  return { kind, name: `@${message.from}`, role: kind === "assignee" ? (role ? `${role} · assignee` : "assignee") : role, mark };
}

/** A recipient as the thread names them. */
function recipientWords(to: string): string {
  return to === "you" ? "you" : to === "board" ? "the board" : `@${to}`;
}

function sameMessage(a: MessageView, b: MessageView): boolean {
  return (
    a === b ||
    (a.id === b.id &&
      a.body === b.body &&
      a.kind === b.kind &&
      a.from === b.from &&
      a.fromRole === b.fromRole &&
      a.to === b.to &&
      a.replyTo === b.replyTo &&
      a.createdAtMs === b.createdAtMs &&
      a.readAtMs === b.readAtMs &&
      a.withheld === b.withheld &&
      a.unreached === b.unreached)
  );
}

/**
 * One message in a task's thread: who spoke (with a mark in their colour), to whom, what kind
 * of message when it is more than a note, when in local time, and how it stands on its way,
 * over its words as Markdown. Its number and what it answers stay small at the side. A long one
 * is folded until asked for.
 */
const ThreadEntry = memo(
  function ThreadEntry({ message, assignee, unfolded, onFold }: { message: MessageView; assignee: string | null; unfolded: boolean; onFold: (id: string) => void }) {
    const bodyId = useId();
    const status = deliveryStatusOf(message);
    const speaker = speakerOf(message, assignee);
    const sentDate = new Date(message.createdAtMs);
    const sentIso = Number.isFinite(sentDate.getTime()) ? sentDate.toISOString() : undefined;
    const sentLocal = formatLocalTime(message.createdAtMs);
    const clock = sentLocal === UNKNOWN_TIME ? UNKNOWN_TIME : sentLocal.slice(11);
    const read = message.readAtMs;
    const timeTitle = read !== undefined ? `Sent ${whenWords(message.createdAtMs)}\nRead ${whenWords(read)}` : `Sent ${whenWords(message.createdAtMs)}`;
    const foldable = isLongMessage(message.body);
    const folded = foldable && !unfolded;
    return (
      <li className="thread-message" data-id={message.id} data-kind={message.kind} data-delivery={status} data-speaker={speaker.kind}>
        <span className="thread-mark" aria-hidden="true">
          {speaker.mark}
        </span>
        <div className="thread-bubble">
          <div className="thread-head">
            <span className="thread-author">{speaker.name}</span>
            {speaker.role ? <span className="thread-role">{speaker.role}</span> : null}
            <span className="thread-to" title={`${message.from} → ${message.to}`}>
              to {recipientWords(message.to)}
            </span>
            {message.kind !== "note" ? <span className="thread-kind">{KIND_LABELS[message.kind]}</span> : null}
            <span className="thread-end">
              <time className="thread-time" dateTime={sentIso} title={timeTitle}>
                {clock}
              </time>
              <span className="thread-status" data-delivery={status} title={deliveryStatusTitle(status, read !== undefined ? whenWords(read) : null)}>
                {DELIVERY_LABELS[status]}
              </span>
            </span>
          </div>
          <div className="thread-body" id={bodyId} data-folded={folded ? "true" : undefined}>
            <SafeMarkdown text={message.body} />
          </div>
          <div className="thread-foot">
            {foldable ? (
              <button type="button" className="thread-fold" aria-expanded={!folded} aria-controls={bodyId} onClick={() => onFold(message.id)}>
                {folded ? "Show more" : "Show less"}
              </button>
            ) : null}
            <span className="thread-ref">
              <span className="thread-id" title={`Board message ${message.id}`}>
                {message.id}
              </span>
              {message.replyTo ? (
                <span className="thread-reply" title={`In reply to ${message.replyTo}`}>
                  reply to {message.replyTo}
                </span>
              ) : null}
            </span>
          </div>
        </div>
      </li>
    );
  },
  (a, b) => a.unfolded === b.unfolded && a.assignee === b.assignee && a.onFold === b.onFold && sameMessage(a.message, b.message),
);
