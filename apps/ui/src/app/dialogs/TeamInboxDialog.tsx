import { useEffect, useMemo, useRef, useState } from "react";
import type { BoardView } from "../../bindings/BoardView";
import type { MessageKind } from "../../bindings/MessageKind";
import type { MessageView } from "../../bindings/MessageView";
import type { TaskView } from "../../bindings/TaskView";
import type { Bridge } from "../../host/bridge";
import {
  type BoardLog,
  DELIVERY_LABELS,
  type DeliveryStatus,
  deliveryStatusOf,
  deliverySummary,
  filterBoardMessages,
  filtersActive,
  formatUtcTime,
  KIND_LABELS,
  MESSAGE_KINDS,
  type MessageFilters,
  NO_FILTERS,
  STATUS_FILTERS,
  type StatusFilter,
  sortTaskIds,
  UNKNOWN_TIME,
  useBoardLog,
} from "../boardMessages";
import { LinkifiedText } from "../markdown";
import { Dialog } from "../parts";

/** What a message's task badge leads to: a task still on the board opens; a gone one is only named. */
export interface MessageTaskLink {
  task: TaskView | undefined;
  onOpen?: ((taskId: string) => void) | undefined;
}

/**
 * What a message's delivery status says when pointed at. `read` is when it was read, already in
 * words (in UTC here, in local time in a task's thread); only a read message has one.
 */
export function deliveryStatusTitle(status: DeliveryStatus, read: string | null): string {
  switch (status) {
    case "read":
      return read ? `Read ${read}` : "Read";
    case "unreached":
      return "Not read yet, and the board noted it did not arrive at the recipient's terminal";
    case "unread":
      return "Not read yet";
    case "pending":
      return "Withheld: waits for your approval";
    case "declined":
      return "Withheld: declined, never delivered";
    case "replaced":
      return "Withheld: replaced by a later message, never delivered";
  }
}

/**
 * One board message as a dense audit row: its number, kind, who to whom, what it answers, when,
 * and how it stands on its way (`data-delivery`), over its words. The Team inbox's; a task's
 * drawer tells its own thread as a conversation.
 */
export function BoardMessageEntry({ message, taskLink }: { message: MessageView; taskLink?: MessageTaskLink | undefined }) {
  const status = deliveryStatusOf(message);
  const sentDate = new Date(message.createdAtMs);
  const sentIso = Number.isFinite(sentDate.getTime()) ? sentDate.toISOString() : undefined;
  const sent = formatUtcTime(message.createdAtMs);
  const read = message.readAtMs !== undefined ? formatUtcTime(message.readAtMs) : null;
  const utc = (stamp: string) => (stamp === UNKNOWN_TIME ? "at an unknown time" : `${stamp} UTC`);
  const statusTitle = deliveryStatusTitle(status, read ? utc(read) : null);
  return (
    <li className="board-message" data-kind={message.kind} data-delivery={status} data-id={message.id}>
      <div className="board-message-head">
        <span className="board-message-id">{message.id}</span>
        <span className="board-message-kind">{KIND_LABELS[message.kind]}</span>
        <span className="board-message-route">
          {message.from} → {message.to}
        </span>
        {message.replyTo ? <span className="board-message-reply">reply to {message.replyTo}</span> : null}
        {taskLink && message.taskId ? <TaskBadge taskId={message.taskId} link={taskLink} /> : null}
        <span className="board-message-end">
          <time
            className="board-message-time"
            dateTime={sentIso}
            title={read ? `Sent ${utc(sent)} · read ${utc(read)}` : `Sent ${utc(sent)}`}
          >
            {sent}
          </time>
          <span className="board-message-status" data-delivery={status} title={statusTitle}>
            {DELIVERY_LABELS[status]}
          </span>
        </span>
      </div>
      <div className="board-message-body">
        <LinkifiedText text={message.body} />
      </div>
    </li>
  );
}

/**
 * The way to older messages than those loaded, where they would come: above an oldest-first
 * list, below a newest-first one. A read that failed is said beside it, and it may be pressed again.
 */
export function LoadOlderMessages({ log, label, at }: { log: Pick<BoardLog, "loadingOlder" | "olderProblem" | "loadOlder">; label: string; at: "top" | "bottom" }) {
  return (
    <div className="board-messages-more" data-at={at}>
      <button type="button" className="quiet-button" disabled={log.loadingOlder} aria-busy={log.loadingOlder} onClick={log.loadOlder}>
        {log.loadingOlder ? "Loading…" : label}
      </button>
      {log.olderProblem ? (
        <span className="board-messages-more-problem" role="alert">
          Could not load them: {log.olderProblem}
        </span>
      ) : null}
    </div>
  );
}

function TaskBadge({ taskId, link }: { taskId: string; link: MessageTaskLink }) {
  if (link.task && link.onOpen) {
    const open = link.onOpen;
    return (
      <button type="button" className="board-message-task" title={`Open ${taskId} · ${link.task.title}`} onClick={() => open(taskId)}>
        {taskId}
      </button>
    );
  }
  return (
    <span className="board-message-task" data-gone={link.task ? undefined : "true"} title={link.task ? `${taskId} · ${link.task.title}` : `${taskId} is no longer on the board`}>
      {taskId}
    </span>
  );
}

/**
 * Every message on the board, read, unread, unreached and withheld, to be looked over and
 * narrowed down. Read with the board's `logPage` call, the latest page first and older ones on
 * asking: nothing here marks a message read. Filters and counts look at what is loaded.
 */
export function TeamInboxDialog({
  bridge,
  board,
  initialTaskId,
  onOpenTask,
  onClose,
}: {
  bridge: Bridge;
  board: BoardView;
  /** Opens narrowed to this task (from a task's drawer). */
  initialTaskId?: string | undefined;
  onOpenTask?: ((taskId: string) => void) | undefined;
  onClose: () => void;
}) {
  const log = useBoardLog(bridge, board.project.slug, board.change);
  // The search takes the keyboard once the dialog has opened (its `showModal` runs first, in
  // the child's effect, and would otherwise leave the first enabled button focused).
  const search = useRef<HTMLInputElement>(null);
  useEffect(() => {
    search.current?.focus({ preventScroll: true });
  }, []);
  const [filters, setFilters] = useState<MessageFilters>({ ...NO_FILTERS, task: initialTaskId ?? "all" });
  const set = <K extends keyof MessageFilters>(key: K, value: MessageFilters[K]) => setFilters((was) => ({ ...was, [key]: value }));

  const all = useMemo(() => log.messages ?? [], [log.messages]);
  const shown = useMemo(() => filterBoardMessages(all, filters), [all, filters]);
  const summary = useMemo(() => deliverySummary(all), [all]);
  const tasks = useMemo(() => new Map(board.tasks.map((task) => [task.id, task])), [board.tasks]);

  // Each list holds its current pick, so a pick never reads as "All" while it narrows the list.
  const members = useMemo(() => {
    const names = new Set(board.members.map((member) => member.name));
    for (const message of all) {
      names.add(message.from);
      names.add(message.to);
    }
    if (filters.member !== "all") names.add(filters.member);
    return [...names].sort((a, b) => a.localeCompare(b));
  }, [board.members, all, filters.member]);
  const taskIds = useMemo(() => {
    const ids: string[] = board.tasks.map((task) => task.id);
    for (const message of all) {
      if (message.taskId) ids.push(message.taskId);
    }
    if (filters.task !== "all" && filters.task !== "none") ids.push(filters.task);
    return sortTaskIds(ids);
  }, [board.tasks, all, filters.task]);

  const narrowed = filtersActive(filters);
  const loaded = log.messages !== null;
  // Older messages come where the list goes back in time: last when newest first, first when oldest first.
  const more = loaded && log.hasMore ? <LoadOlderMessages log={log} label="Load older messages" at={filters.order === "newest" ? "bottom" : "top"} /> : null;
  const quick: Array<{ status: StatusFilter; count: number; words: string }> = [
    { status: "unread", count: summary.unread, words: "unread" },
    { status: "unreached", count: summary.unreached, words: "unreached" },
    { status: "withheld", count: summary.withheld, words: "withheld" },
  ];

  return (
    <Dialog kind="wide" labelledBy="team-inbox-title" onClose={onClose}>
      <div className="team-inbox">
        <header className="team-inbox-head">
          <div className="dialog-header">
            <h2 id="team-inbox-title">Team inbox</h2>
            <p className="dialog-help">
              Every message recorded on this board — read, unread, unreached, and withheld — between all team members and you. Looking here marks nothing as read; your own Inbox still does.
            </p>
          </div>
          <div className="team-inbox-head-actions">
            <button type="button" className="quiet-button" disabled={log.loading} aria-busy={log.loading} onClick={log.refresh}>
              Refresh
            </button>
            <button type="button" className="quiet-button" onClick={onClose}>
              Close
            </button>
          </div>
        </header>

        <div className="team-inbox-filters" role="group" aria-label="Filter messages">
          <div className="team-inbox-filter-row">
            <input
              type="search"
              className="team-inbox-search"
              aria-label="Search messages"
              placeholder="Search number, words, member or task…"
              value={filters.query}
              onChange={(event) => set("query", event.target.value)}
              autoComplete="off"
              spellCheck={false}
              ref={search}
            />
            <button
              type="button"
              className="quiet-button team-inbox-order"
              title={filters.order === "newest" ? "Newest first: press for oldest first" : "Oldest first: press for newest first"}
              onClick={() => set("order", filters.order === "newest" ? "oldest" : "newest")}
            >
              {filters.order === "newest" ? "Newest first" : "Oldest first"}
            </button>
            <button type="button" className="quiet-button" disabled={!narrowed} onClick={() => setFilters((was) => ({ ...NO_FILTERS, order: was.order }))}>
              Clear filters
            </button>
          </div>
          <div className="team-inbox-selects">
            <label className="team-inbox-field" data-active={filters.status !== "all" ? "true" : undefined}>
              <span>Status</span>
              <select aria-label="Filter by status" value={filters.status} onChange={(event) => set("status", event.target.value as StatusFilter)}>
                {STATUS_FILTERS.map((one) => (
                  <option key={one.value} value={one.value}>
                    {one.label}
                  </option>
                ))}
              </select>
            </label>
            <label className="team-inbox-field" data-active={filters.member !== "all" ? "true" : undefined}>
              <span>Member</span>
              <select aria-label="Filter by member" value={filters.member} onChange={(event) => set("member", event.target.value)}>
                <option value="all">All members</option>
                {members.map((name) => (
                  <option key={name} value={name}>
                    {name}
                  </option>
                ))}
              </select>
            </label>
            <label className="team-inbox-field" data-active={filters.task !== "all" ? "true" : undefined}>
              <span>Task</span>
              <select aria-label="Filter by task" value={filters.task} onChange={(event) => set("task", event.target.value)}>
                <option value="all">All tasks</option>
                <option value="none">No task</option>
                {taskIds.map((id) => {
                  const task = tasks.get(id);
                  return (
                    <option key={id} value={id}>
                      {task ? `${id} · ${task.title}` : id}
                    </option>
                  );
                })}
              </select>
            </label>
            <label className="team-inbox-field" data-active={filters.kind !== "all" ? "true" : undefined}>
              <span>Kind</span>
              <select aria-label="Filter by kind" value={filters.kind} onChange={(event) => set("kind", event.target.value as "all" | MessageKind)}>
                <option value="all">All kinds</option>
                {MESSAGE_KINDS.map((kind) => (
                  <option key={kind} value={kind}>
                    {KIND_LABELS[kind]}
                  </option>
                ))}
              </select>
            </label>
          </div>
        </div>

        <div className="team-inbox-summary" aria-live="polite">
          <span className="team-inbox-count">{loaded ? `${shown.length} of ${summary.total}${log.hasMore ? "+" : ""} messages` : "Reading the board's messages…"}</span>
          {quick
            .filter((one) => one.count > 0)
            .map((one) => (
              <button
                key={one.status}
                type="button"
                className="team-inbox-chip"
                data-status={one.status}
                aria-pressed={filters.status === one.status}
                title={filters.status === one.status ? "Show every status again" : `Show only ${one.words} messages`}
                onClick={() => set("status", filters.status === one.status ? "all" : one.status)}
              >
                {one.count} {one.words}
              </button>
            ))}
          {loaded && log.hasMore ? (
            <span className="team-inbox-partial" title="Older messages are on the board but not loaded yet. Load older messages to look through them too.">
              Filters and counts cover loaded messages only
            </span>
          ) : null}
        </div>

        <div className="team-inbox-list" role="region" aria-label="Board messages" tabIndex={0}>
          {log.problem ? (
            <p className="dialog-refusal" role="alert">
              {loaded ? `Could not refresh the messages: ${log.problem}` : `Could not read the board's messages: ${log.problem}`}
            </p>
          ) : null}
          {!loaded ? (
            log.problem ? null : <p className="team-inbox-empty">Reading…</p>
          ) : all.length === 0 && !log.hasMore ? (
            <p className="team-inbox-empty">No messages on this board yet.</p>
          ) : (
            <>
              {filters.order === "oldest" ? more : null}
              {shown.length === 0 ? (
                <div className="team-inbox-empty">
                  <p>{log.hasMore ? "No loaded messages match these filters." : "No messages match these filters."}</p>
                  <button type="button" className="quiet-button" onClick={() => setFilters((was) => ({ ...NO_FILTERS, order: was.order }))}>
                    Clear filters
                  </button>
                </div>
              ) : (
                <ol className="board-messages">
                  {shown.map((message) => (
                    <BoardMessageEntry key={message.id} message={message} taskLink={{ task: message.taskId ? tasks.get(message.taskId) : undefined, onOpen: onOpenTask }} />
                  ))}
                </ol>
              )}
              {filters.order === "newest" ? more : null}
            </>
          )}
        </div>
      </div>
    </Dialog>
  );
}
