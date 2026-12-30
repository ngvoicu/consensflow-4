import { RecoveryActions } from "./RecoveryActions";
import { Fragment, useEffect, useId, useMemo, useRef, useState, useSyncExternalStore } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { BrowserAuthState } from "../bindings/BrowserAuthState";
import type { BrowserLoginRequester } from "../bindings/BrowserLoginRequester";
import type { BrowserLoginRequestView } from "../bindings/BrowserLoginRequestView";
import type { KeptTask } from "../bindings/KeptTask";
import type { MemberView } from "../bindings/MemberView";
import type { MessageView } from "../bindings/MessageView";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import type { Link, LinkState } from "../host/link";
import { CopySetupAddress, displaySafePath, openLabel, type OwnerStep, ownerStepOf, OwnerStepWords, sameUserNotice } from "./browser";
import { LimitLines, TryAgain, Words } from "./Cooldowns";
import { useHiddenNotices } from "./hiddenNotices";
import { useCardsNow, useStopStart } from "./hooks";
import {
  attentionWords, type Cells, type ChiefLane, cellOf, gaveUpOn, type GroupRole, groupMarks, type InTerminal, type Lane, laneGroupsOf, lanesOf, queueLabel,
  type SharedQueue, waitingForYou,
} from "./lanes";
import { keep, kept } from "./layout";
import { LinkifiedText } from "./markdown";
import { LaunchWarningMark, MemberNote } from "./MemberNote";
import { Dialog, Icon, ICONS, IconButton, Lamp, OutcomeBadge, Problem } from "./parts";
import { PROJECT_ACTS, type ProjectAct, type ProjectActs, useProjectActs } from "./projectActs";
import { effectiveRole } from "./roles";
import {
  asTerminal, blockedTimingWords, boardLinkLabels, cardNeeds, columnOf, COLUMNS, heldBesideLink, heldOnResume, holdWords, inHand, limitPlain, limitWords,
  linkNeedsAttention, memberLine, memberNow, restartPending, restingCardWords, runsNow, satisfiesNeed, shortfall, stateWords, taskAge,
  taskRefusalWords, taskTerminals, taskTerminalSlots, type TerminalSlot, terminalTitle, unsaid,
} from "./words";
import { HIRED_AS_ADVISOR_TIP, hiredAs, roleName } from "./projectForms";

/** What the board lets the person do from it. */
export interface BoardActions {
  /** The terminals shown in the dock now, by their members' names. */
  shown: string[];
  /** Brings a member's terminal into view: its task's, when a task is named. */
  onShowTerminal: (member: string, task?: string | null) => void;
  onHideTerminal: (member: string) => void;
  onOpenTask: (task: TaskView) => void;
  onOpenStack: (title: string, tasks: TaskView[]) => void;
  onInbox: () => void;
  onChanged: () => void;
  onSaid?: ((words: string) => void) | undefined;
  approvals?: ApprovalReviews | undefined;
  /** The acts on projects that the window runs, shared with the cards on its left. The board's own where it is drawn alone. */
  projectActs?: ProjectActs | undefined;
  blockedOnly?: boolean;
  onTeamSettings?: (member: string) => void;
  logins?: LoginRequests | undefined;
}

/**
 * The host's CF4 browser as For You shows it: what it waits for its owner to do, the sign-ins
 * agents wait for in it, and what the person may do about each. They are the host's, not a
 * project's: its one browser is shared by every project on it. Each act answers why it failed, or
 * `null` when it succeeded.
 */
export interface LoginRequests {
  /** One for each site asked for, however many agents ask for it. */
  pending: readonly BrowserLoginRequestView[];
  /** The host the window is on, said where a request names none. */
  hostLabel: string;
  /** What the browser is doing, where the host has said. */
  state?: BrowserAuthState | undefined;
  /** Plain-language host-shared and same-user notice sent by the host, when present. */
  sameUserNotice?: string | undefined;
  /** Opens, connects or shows the browser (in the remote viewer on a host with no screen), on the page of `request` if there is one. */
  onShowBrowser: (request?: BrowserLoginRequestView) => Promise<string | null>;
  /** Ends the browser: agents cannot use it until the person opens it. */
  onStop: () => Promise<string | null>;
  /** Tells the agents that wait for it that the person has signed in. */
  onDone: (request: BrowserLoginRequestView) => Promise<string | null>;
  onDismiss: (request: BrowserLoginRequestView) => Promise<string | null>;
}

const taskNumber = (id: string) => Number(id.replace(/^T-/i, "")) || 0;

/**
 * Mirrors the host's keep rule for deleting terminal (`finished`, `cancelled`) tasks:
 * previewed in the UI before calling the authoritative host mutation.
 */
export function finishedTaskKeepReason(task: TaskView, allTasks: readonly TaskView[]): string | null {
  if (columnOf(task.state) !== "finished") {
    return null;
  }
  // Cancelled, or finished short of a success: deleting it would drop the need that holds its dependents.
  if (!satisfiesNeed(task)) {
    const waiting = [...new Set(allTasks.filter((other) => columnOf(other.state) !== "finished" && other.needs?.includes(task.id)).map((other) => other.id))].sort(
      (a, b) => taskNumber(a) - taskNumber(b),
    );
    if (waiting.length > 0) {
      return `needed by unfinished ${waiting.join(", ")}`;
    }
  }
  const continuers = allTasks
    .filter(
      (other) =>
        other.id !== task.id &&
        other.continueFrom === task.id &&
        columnOf(other.state) !== "finished",
    )
    .map((other) => other.id)
    .sort((a, b) => taskNumber(a) - taskNumber(b));
  if (continuers.length > 0) {
    return `pending continuation by ${continuers.join(", ")}`;
  }
  return null;
}

function partitionFinishedTasks(tasks: readonly TaskView[]): { finished: TaskView[]; deletable: TaskView[]; kept: KeptTask[] } {
  const finished = tasks.filter((task) => columnOf(task.state) === "finished");
  const deletable: TaskView[] = [];
  const keptList: KeptTask[] = [];
  for (const task of finished) {
    const why = finishedTaskKeepReason(task, tasks);
    if (why) {
      keptList.push({ id: task.id, why });
    } else {
      deletable.push(task);
    }
  }
  return { finished, deletable, kept: keptList };
}

/**
 * The board: what waits for the person, then every task, a row for each member. `sessionScope`
 * is the host connected to, for what the window keeps of one host's terminals only.
 */
export function BoardPage({ bridge, board, actions, sessionScope }: { bridge: Bridge; board: BoardView; actions: BoardActions; sessionScope?: string | undefined }) {
  return (
    <>
      {board.project.paused ? <Paused bridge={bridge} board={board} acts={actions.projectActs} onChanged={actions.onChanged} /> : null}
      <ForYou bridge={bridge} board={board} actions={actions} sessionScope={sessionScope} />
      <Kanban bridge={bridge} board={board} actions={actions} />
    </>
  );
}

/**
 * A paused project: the host opens every project paused, and a closed one is paused, so
 * that no member is started until the person says so. Resume leaves stopped members and
 * terminals held for inspection alone. Say here which members could not start.
 *
 * One that is paused and not closed still runs its routines: Close, offered beside Resume, ends
 * what they started.
 *
 * An archived project is paused too, and is restored before it is resumed: its one act here is
 * Restore, which returns it to closed and starts no terminal. The host refuses its Resume.
 *
 * `acts` are the window's, shared with the project's card: an act under way from either is under
 * way here, and is not asked for twice. Drawn alone, the board has its own, of the one host it knows.
 */
export function Paused({ bridge, board, acts, onChanged }: { bridge: Bridge; board: BoardView; acts?: ProjectActs | undefined; onChanged: () => void }) {
  const [problem, setProblem] = useState<string | null>(null);
  const own = useProjectActs(bridge, "");
  const { pending, run } = acts ?? own;
  const { slug } = board.project;
  const archived = Boolean(board.project.archived);
  const closed = Boolean(board.project.closed);
  const mine: ProjectAct = archived ? "restore" : "resume";
  const runsRoutines = !archived && !closed && board.routinesAttention !== undefined;
  const underWay = pending.get(slug) ?? null;
  const hasHold = board.members.some((member) => restartPending(member) || member.boardLinks?.some(heldOnResume));
  const section = useRef<HTMLElement>(null);
  // Restore and Close each take their own button away: the keyboard stays here, on the line that now offers Resume.
  const movedHere = useRef(false);
  useEffect(() => {
    if (!archived && movedHere.current) {
      movedHere.current = false;
      const focused = document.activeElement;
      if (focused === null || focused === document.body) section.current?.focus();
    }
  }, [archived, closed]);
  const act = async (which: ProjectAct) => {
    const asked = run(slug, which);
    if (!asked) {
      return;
    }
    setProblem(null);
    // Said before the answer: the board may show it moved first.
    movedHere.current = which !== "resume";
    const result = await asked;
    if (!result?.ok) {
      movedHere.current = false;
    }
    // Answered for a host the window has left: nothing here is that answer's to say.
    if (!result) {
      return;
    }
    setProblem(result.words);
    onChanged();
  };
  const name = `This thread is ${archived ? "archived" : closed ? "closed" : "paused"}`;
  const now = closed
    ? "No terminals run while closed, and routines wait."
    : runsRoutines
      ? "No terminals run while paused, except those a routine starts. Close stops routines too."
      : "No terminals run while paused.";
  const resumed = hasHold
    ? "Resume skips stopped members and terminals held for a board link check."
    : "Resume restarts active team members; stopped ones stay stopped.";
  return (
    <section className="paused" ref={section} tabIndex={-1} data-archived={archived ? "true" : undefined} aria-label={name}>
      <div className="paused-line">
        <h2 className="paused-name">{name}</h2>
        <span className="paused-words">
          {archived
            ? "Kept whole, and no terminals run. Restore returns it to Closed without starting any; resume it from there."
            : `${now} ${resumed}`}
        </span>
        {/* Its own button for each act: a second press meant for Restore never lands on Resume. */}
        {[...(runsRoutines ? (["close"] as const) : []), mine].map((one) => (
          <button
            key={one}
            type="button"
            className={one === mine ? "primary-button" : "quiet-button"}
            disabled={underWay !== null}
            aria-busy={underWay === one || undefined}
            title={`${PROJECT_ACTS[one].name} this thread`}
            onClick={() => void act(one)}
          >
            {underWay === one ? PROJECT_ACTS[one].doing : PROJECT_ACTS[one].name}
          </button>
        ))}
      </div>
      {problem ? <Problem>{problem}</Problem> : null}
    </section>
  );
}

type ReviewState = {
  editing: boolean;
  /** null follows the live draft. Even an empty local edit belongs to the person. */
  edit: string | null;
  choice: { version: MessageView; use: "draft" | "edit" } | null;
  action: "approve" | "decline" | "done" | null;
  problem: string | null;
};

/** One editor for both views. Publish changes synchronously so a second press in either
 * view sees a request already underway, even before React has disabled its buttons. */
function newReview(first: MessageView) {
  let state: ReviewState = { editing: false, edit: null, choice: null, action: null, problem: null };
  const views = new Set<() => void>();
  return {
    first,
    snapshot: () => state,
    subscribe(redraw: () => void) {
      views.add(redraw);
      return () => views.delete(redraw);
    },
    visible: () => views.size > 0,
    update(patch: Partial<ReviewState>) {
      state = { ...state, ...patch };
      for (const redraw of views) redraw();
    },
  };
}

type Reviews = Map<string, ReturnType<typeof newReview>>;
export interface ApprovalReviews {
  drafts: Reviews;
  connected: () => boolean;
}

/** Retain unsent edits in this window only, across dialog closes, project visits and
 * transient reconnects. Forget a draft once the board no longer holds it for approval. */
export function useApprovalReviews(link: Link, scope: string, connection: LinkState, board: BoardView | null, blocked: boolean): ApprovalReviews {
  const since = connection.kind === "connected" ? connection.since : null;
  const [held, setHeld] = useState(() => ({
    link, scope, since, board: null as BoardView | null, stale: false, projects: new Map<string, Reviews>(),
  }));
  const sameHost = held.link === link && held.scope === scope;
  let next = held;
  if (!sameHost || since !== held.since || board !== held.board) {
    // useBoard keeps the previous snapshot on screen until the reconnected host answers.
    const stale = board === held.board && (!sameHost || since !== held.since || held.stale);
    const projects = sameHost ? new Map(held.projects) : new Map<string, Reviews>();
    if (board && !stale) {
      const previous = projects.get(board.project.slug);
      const drafts: Reviews = new Map();
      for (const message of board.pendingApprovals ?? []) {
        const saved = previous?.get(message.id);
        // The host renders current names in from/to, even for a draft already under review.
        drafts.set(message.id, saved && saved.first.createdAtMs === message.createdAtMs ? saved : newReview(message));
      }
      projects.set(board.project.slug, drafts);
    }
    next = { link, scope, since, board, stale, projects };
    setHeld(next);
  }
  return {
    drafts: next.projects.get(board?.project.slug ?? "") ?? new Map(),
    connected: () => {
      const live = link.state();
      return !blocked && !next.stale && connection.kind === "connected" && live.kind === "connected" &&
        live.since === since && live.host?.hostId === connection.host?.hostId && live.host?.bootId === connection.host?.bootId;
    },
  };
}

const sameVersion = (a: MessageView, b: MessageView) => a.revision === b.revision && a.body === b.body;

/** One Counsel draft message held pending the person's approval before delivery to Chief. */
export function PendingApprovalStrip({
  bridge,
  project,
  message,
  approvals,
  onChanged,
  onSaid,
}: {
  bridge?: Bridge | undefined;
  project: string;
  message: MessageView;
  approvals?: ApprovalReviews | undefined;
  onChanged?: (() => void) | undefined;
  onSaid?: ((words: string) => void) | undefined;
}) {
  const [local] = useState(() => newReview(message));
  const review = approvals?.drafts.get(message.id) ?? local;
  const state = useSyncExternalStore(review.subscribe, review.snapshot);
  const { editing, edit, choice, action, problem } = state;
  const group = useId();
  const revised = !sameVersion(message, review.first);
  // A refusal or an uncertain result needs a fresh review even if the host still
  // reports the same revision. Never infer the outcome from the wording of an error.
  const needsReview = revised || problem !== null;
  // Every draft held for the person has one; without it there is nothing to bind an approval to.
  const missingRevision = message.revision === undefined;
  const dirty = edit !== null;
  const draft = edit ?? message.body;
  const chosen = choice && sameVersion(choice.version, message) ? choice.use : null;
  const selected = needsReview ? chosen : dirty ? "edit" : "draft";
  const busy = action !== null;
  const connected = () => !approvals || approvals.connected();
  const canSend = !missingRevision && selected !== null && (selected !== "edit" || draft.trim() !== "");
  const revision = `revision ${message.revision}`;

  const decide = async (decision: "approve" | "decline") => {
    if (!bridge || busy || review.snapshot() !== state || !connected() || (decision === "approve" && !canSend)) return;
    review.update({ action: decision });
    // Bind both approval paths to the snapshot shown here, including revision zero. Never
    // retry a refusal with a newer version.
    const answer = await ask(bridge, project, decision === "decline"
      ? { call: "messageDecline", message_id: message.id }
      : {
          call: "messageApprove",
          message_id: message.id,
          ...(message.revision !== undefined ? { reviewed: message.revision } : {}),
          ...(selected === "edit" ? { body: draft.trim() } : {}),
        });
    const result = answer.ok && answer.reply.reply === "message" ? answer.reply.message : null;
    if (result?.id !== message.id || result.withheld !== (decision === "approve" ? undefined : "declined")) {
      review.update({ action: null, choice: null, problem: answer.ok ? "The host did not confirm this decision." : answer.why });
    } else {
      review.update({ action: "done", problem: null });
      if (review.visible()) onSaid?.(`${decision === "approve" ? "Approved and sent" : "Declined"} ${message.id} to @${result.to}.`);
    }
    // A refusal may be the first news of a revision. Refresh the board, never reread the Inbox.
    if (!review.visible()) return;
    onChanged?.();
  };

  return (
    <li className="strip" data-kind="approval" data-message={message.id}>
      <div className="strip-line">
        <span className="strip-number">{message.id}</span>
        <span className="strip-title">
          <strong>@{message.from}</strong> → <strong>@{message.to}</strong>
          {editing && !(dirty && needsReview) ? null : (
            <span className="approval-body">
              : <LinkifiedText text={message.body} />
            </span>
          )}
        </span>
        <span className="strip-route" aria-live="polite" aria-atomic="true">
          {message.revision ? `revision ${message.revision} · ` : ""}awaiting your approval
        </span>
      </div>
      {editing ? (
        <div className="approval-editor">
          {needsReview && dirty ? <strong>Your edit</strong> : null}
          <textarea
            className="approval-edit"
            aria-label={`Edit ${message.id} before sending`}
            value={draft}
            rows={3}
            readOnly={busy}
            onChange={(event) => {
              const text = event.target.value;
              review.update({ edit: text === message.body ? null : text, choice: null });
            }}
          />
        </div>
      ) : null}
      {bridge && missingRevision ? (
        <Problem>
          The host did not report this draft’s revision. Refresh before approving.{" "}
          <button type="button" className="quiet-button" disabled={busy || !connected()} onClick={onChanged}>Refresh draft</button>
        </Problem>
      ) : bridge && needsReview ? (
        <div className="approval-review" role="group" aria-label={`Review ${message.id} before sending`}>
          <p role="status">
            {revised ? `@${message.from} revised this draft. ` : ""}
            {dirty ? "Choose which text to send." : "Review the text again before sending."}
          </p>
          <label>
            <input
              type={dirty ? "radio" : "checkbox"}
              name={group}
              checked={selected === "draft"}
              disabled={busy}
              onChange={(event) => review.update({ choice: event.target.checked ? { version: message, use: "draft" } : null })}
            />
            {dirty ? `Use ${revision}` : `I reviewed ${revision}`}
          </label>
          {dirty ? (
            <label>
              <input
                type="radio"
                name={group}
                checked={selected === "edit"}
                disabled={busy || !draft.trim()}
                onChange={() => review.update({ choice: { version: message, use: "edit" } })}
              />
              Use my edit
            </label>
          ) : null}
        </div>
      ) : null}
      {bridge ? (
        <div className="strip-actions">
          <button
            type="button"
            className="primary-button"
            disabled={busy || !connected() || !canSend}
            onClick={() => void decide("approve")}
          >
            {action === "approve" ? "Sending…" : "Approve & send"}
          </button>
          <button
            type="button"
            className="quiet-button"
            disabled={busy}
            onClick={() => review.update({ editing: !editing, edit: null, choice: null })}
          >
            {editing ? "Cancel edit" : "Edit"}
          </button>
          <button type="button" className="danger-button" disabled={busy || !connected()} onClick={() => void decide("decline")}>
            {action === "decline" ? "Declining…" : "Decline"}
          </button>
        </div>
      ) : null}
      {!busy && problem ? <Problem>{problem}</Problem> : null}
    </li>
  );
}

/** Who asks for a sign-in: "@w1 (T-4 · pantry)". */
const requesterWords = ({ member, taskId, projectSlug }: BrowserLoginRequester) => `@${member} (${taskId === undefined ? projectSlug : `${taskId} · ${projectSlug}`})`;

/** Asks one thing at a time of the host's browser for a strip, and keeps why the last one came to nothing. */
function useBrowserAsk<Act extends string>() {
  const [asking, setAsking] = useState<Act | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const run = async (act: Act, request: () => Promise<string | null>, prefix?: string) => {
    setAsking(act);
    setProblem(null);
    const why = await request();
    setAsking(null);
    setProblem(why === null ? null : prefix ? `${prefix}: ${why}` : why);
  };
  return { asking, problem, setProblem, run };
}

/**
 * What the host's CF4 browser waits for its owner to do before agents can use it: its one-time
 * setup, Chrome's own Allow question, or being connected again. One for the host, whether or not
 * an agent waits for a sign-in.
 */
function OwnerStepStrip({ step, logins }: { step: OwnerStep; logins: LoginRequests }) {
  const { asking, problem, run } = useBrowserAsk<"show" | "stop">();
  const busy = asking !== null;
  return (
    <li className="strip" data-kind="browser-step" data-step={step}>
      <div className="strip-line">
        <span className="strip-number">Browser</span>
        <span className="strip-title">
          <OwnerStepWords step={step} hostLabel={logins.hostLabel} />
        </span>
        <span className="strip-route">{step === "disconnected" ? "not connected" : "in its window"}</span>
      </div>
      <div className="strip-actions">
        {step === "awaitingSetup" ? <CopySetupAddress /> : null}
        <button type="button" className="primary-button" disabled={busy} aria-busy={asking === "show" || undefined} onClick={() => void run("show", () => logins.onShowBrowser())}>
          {openLabel(step, asking === "show")}
        </button>
        <button
          type="button"
          className="quiet-button"
          disabled={busy}
          aria-busy={asking === "stop" || undefined}
          title="Closes the CF4 browser. Agents cannot use it until you open it."
          onClick={() => void run("stop", logins.onStop)}
        >
          {asking === "stop" ? "Stopping…" : step === "disconnected" ? "Stop" : "Not now"}
        </button>
      </div>
      {problem !== null ? <Problem>{problem}</Problem> : null}
    </li>
  );
}

/**
 * A sign-in agents wait for in the host's CF4 browser: the site, the host, who asks and why,
 * a compact host-shared/same-user notice, and what to do about it. The host opens the page by
 * itself unless another one is in front, the browser waits for its owner, or opening it failed
 * (surfaced via `request.openError`). Done tells the waiting agents, and is there only while they
 * can use the browser. Neither it nor Dismiss closes anything.
 */
function LoginRequestStrip({ request, logins }: { request: BrowserLoginRequestView; logins: LoginRequests }) {
  const { asking, problem, setProblem, run } = useBrowserAsk<"show" | "done" | "dismiss">();

  // Drop an older action error when the host updates or clears `openError` on this request.
  useEffect(() => {
    setProblem(null);
  }, [request.openError, setProblem]);

  const host = request.hostLabel || logins.hostLabel;
  // The page asked for, where it says more than its site, and never its query or fragment.
  const page = displaySafePath(request.url);
  const requesters = [...new Set(request.requesters.map(requesterWords))];
  const reasons = [...new Set(request.requesters.map((one) => one.reason.trim()).filter((reason) => reason !== ""))];
  const openError = request.openError?.trim() || null;
  const busy = asking !== null;
  const displayedError = !busy ? (problem ?? openError) : null;

  return (
    <li className="strip" data-kind="login-request" data-request={request.id}>
      <div className="strip-line">
        <span className="strip-number">Login</span>
        <span className="strip-title">
          <span className="login-site">
            Sign in to <strong>{request.origin}</strong>
            {page !== "" ? <span className="login-page">{page}</span> : null}
          </span>
          <span className="login-who">
            Asked by <b>{requesters.join(", ")}</b>
            {reasons.length > 0 ? `: ${reasons.join(" · ")}` : null}
          </span>
        </span>
        <span className="strip-route">CF4 browser on {host}</span>
      </div>
      <div className="strip-actions">
        <button type="button" className="primary-button" disabled={busy} aria-busy={asking === "show" || undefined} onClick={() => void run("show", () => logins.onShowBrowser(request))}>
          {openLabel(logins.state, asking === "show")}
        </button>
        {logins.state === "ready" ? (
          <button
            type="button"
            className="quiet-button"
            disabled={busy}
            aria-busy={asking === "done" || undefined}
            title="Tell the waiting agents that you have signed in"
            onClick={() => void run("done", () => logins.onDone(request))}
          >
            {asking === "done" ? "Finishing…" : "Done"}
          </button>
        ) : null}
        <button
          type="button"
          className="quiet-button"
          disabled={busy}
          aria-busy={asking === "dismiss" || undefined}
          onClick={() => void run("dismiss", () => logins.onDismiss(request), "Not dismissed")}
        >
          {asking === "dismiss" ? "Dismissing…" : "Dismiss"}
        </button>
      </div>
      {displayedError !== null ? <Problem>{displayedError}</Problem> : null}
      <p className="login-notice">
        <Icon paths={ICONS.info} />
        <span>{logins.sameUserNotice?.trim() || sameUserNotice(host)}</span>
      </p>
    </li>
  );
}

/** Which terminal a notice is of: its member's, and its task's where the member has one for each. */
const terminalOf = ({ member, task }: InTerminal) => `${member.name} ${task ?? ""}`;

/**
 * What waits for the person: what the host's CF4 browser needs of them, sign-ins agents ask for
 * in it, pending Counsel drafts, what was written to them, and blocked terminals. A blocked terminal's notice can be
 * hidden here, for that wait of that terminal and in this window only (`hiddenNotices`): the head
 * counts the hidden and shows them again.
 */
export function ForYou({
  bridge,
  board,
  actions,
  sessionScope = "default",
}: {
  bridge?: Bridge | undefined;
  board: BoardView;
  actions: Pick<BoardActions, "onShowTerminal" | "onInbox"> & Partial<Pick<BoardActions, "onChanged" | "onSaid" | "approvals" | "logins">>;
  /** The host connected to; one scope where the window knows of one host only. */
  sessionScope?: string | undefined;
}) {
  const waits = useMemo(() => waitingForYou(board), [board]);
  const notices = useHiddenNotices(sessionScope, board.project.slug, waits.inTerminal);
  const logins = actions.logins;
  const step = ownerStepOf(logins?.state);
  const visibleCount = (step === null ? 0 : 1) + (logins?.pending.length ?? 0) + waits.inboxCount + notices.visible.length;
  const hiddenCount = notices.hidden.length;
  const section = useRef<HTMLElement>(null);
  // A press that takes its own button away says where the keyboard goes next: to the button that
  // undoes a hiding, or to the first of the notices it shows again.
  const focusNext = useRef<string | null>(null);
  useEffect(() => {
    if (focusNext.current !== null) {
      section.current?.querySelector<HTMLElement>(focusNext.current)?.focus();
      focusNext.current = null;
    }
  });
  return (
    <section className="foryou" ref={section} data-empty={visibleCount === 0 ? "true" : undefined} aria-label="For you">
      <div className="foryou-head">
        <h2 className="foryou-name">For you</h2>
        <span className="foryou-status">{visibleCount === 0 ? "Nothing waiting" : `${visibleCount} waiting`}</span>
        {hiddenCount > 0 ? (
          <button
            type="button"
            className="foryou-unhide"
            aria-label={`Show ${hiddenCount} hidden terminal ${hiddenCount === 1 ? "notice" : "notices"}`}
            onClick={() => {
              const [first] = notices.hidden;
              if (first) focusNext.current = `.strip[data-terminal="${CSS.escape(terminalOf(first))}"] button`;
              notices.showHidden();
            }}
          >
            Show {hiddenCount} hidden
          </button>
        ) : null}
      </div>
      {visibleCount > 0 ? (
        <ul className="strips">
          {logins && step !== null ? <OwnerStepStrip key={step} step={step} logins={logins} /> : null}
          {logins?.pending.map((request) => <LoginRequestStrip key={request.id} request={request} logins={logins} />)}
          {waits.pendingApprovals.map((pending) => (
            <PendingApprovalStrip
              key={`${board.project.slug}:${pending.id}`}
              bridge={bridge}
              project={board.project.slug}
              message={pending}
              approvals={actions.approvals}
              onChanged={actions.onChanged}
              onSaid={actions.onSaid}
            />
          ))}
          {notices.visible.map((waiting) => {
            const { member, task } = waiting;
            return (
              <li key={terminalOf(waiting)} className="strip" data-kind="terminal" data-terminal={terminalOf(waiting)}>
                <div className="strip-line">
                  <span className="strip-number">{member.role === "chief" ? "Chief" : (task ?? board.tasks.find((one) => one.assignee === member.name && inHand(one))?.id ?? "Team member")}</span>
                  <span className="strip-title">
                    {member.role === "chief" ? "The Chief of Staff" : task !== null ? terminalTitle(member, task) : `@${member.name}`} waits for you in its terminal{member.status?.msg ? `: ${member.status.msg}` : "."}
                  </span>
                  <span className="strip-route">answer it there</span>
                </div>
                <div className="strip-actions">
                  <button type="button" className="quiet-button" onClick={() => actions.onShowTerminal(member.name, task)}>
                    Show terminal
                  </button>
                  <button
                    type="button"
                    className="note-dismiss strip-hide"
                    aria-label="Hide this notice"
                    title="Hide this notice"
                    onClick={() => {
                      focusNext.current = ".foryou-unhide";
                      notices.hide(waiting);
                    }}
                  >
                    ×
                  </button>
                </div>
              </li>
            );
          })}
          {waits.unread > 0 ? (
            <li className="strip" data-kind="question">
              <div className="strip-line">
                <span className="strip-number">{waits.unread}</span>
                <span className="strip-title">
                  {waits.unread === 1 ? "1 unread message" : `${waits.unread} unread messages`} in your board inbox.
                </span>
                <span className="strip-route">in the inbox</span>
              </div>
              <div className="strip-actions">
                <button type="button" className="quiet-button" onClick={actions.onInbox}>
                  Read {waits.unread === 1 ? "it" : "them"}
                </button>
              </div>
            </li>
          ) : null}
        </ul>
      ) : null}
    </section>
  );
}

const groupKey = (project: string) => `board.groups.${project}`;

/** The visible Board owns the live status. Cards repeat the words without a second announcement. */
function BoardLinks({ links }: { links: ReturnType<typeof boardLinkLabels> | undefined }) {
  return links?.map((link) => (
    <span key={link.task ?? "seat"} className={linkNeedsAttention(link) ? "row-held" : "row-status"} data-board-link={link.state} role="status">
      {link.words}
    </span>
  ));
}

/**
 * A folded band's count of limits: on hold in amber, the rest neutral. A screen reader reads the
 * count and each member's words after it, once; a pointer finds the same words in the count's tip.
 */
function LimitMarks({ limits }: { limits: Array<{ name: string; words: NonNullable<ReturnType<typeof limitWords>> }> }) {
  const mark = (list: typeof limits, kind: "hold" | "limit", text: string) => {
    if (!list.length) return null;
    const names = list.map(({ name, words }) => `@${name}: ${limitPlain(words)}`).join("; ");
    return (
      <li key={kind} className="group-mark-item">
        {/* The tip is on the count as shown, which a screen reader is not given: on the item it
            would be read as its name or its description, after the same words in its text. */}
        <span className="group-mark" data-mark={kind} aria-hidden="true" title={names}>
          {text}
        </span>
        <span className="visually-hidden">
          {text}: {names}
        </span>
      </li>
    );
  };
  const holds = limits.filter(({ words }) => words.onHold);
  const others = limits.filter(({ words }) => !words.onHold);
  return (
    <>
      {mark(holds, "hold", `Blocked ${holds.length}`)}
      {mark(others, "limit", `${others.length} ${others.length === 1 ? "limit" : "limits"}`)}
    </>
  );
}

/** The rail is the existing Expand Board button. Keep the full wording available if clipped. */
export function BoardRailLinks({ members }: { members: readonly MemberView[] }) {
  const links = members.flatMap((member) => boardLinkLabels(member, true).map((link) => ({ ...link, member })));
  if (!links.length) return null;
  return (
    <span className="board-rail-report" title={links.map((link) => link.words).join(" / ")}>
      <span>
        {links.map((link, index) => (
          <Fragment key={`${link.member.name} ${link.task}`}>
            {index ? " / " : null}
            <span data-board-link={link.state} role={link.member.role === "counsel" ? undefined : "status"}>{link.words}</span>
          </Fragment>
        ))}
      </span>
    </span>
  );
}

/**
 * The rail's count of members whose unread messages the board gave up delivering: a folded band
 * counts each as needing attention, and the rail has no other words for them. Each member and
 * why are in the count's tip and, for a screen reader, after it.
 */
export function BoardRailAttention({ members }: { members: readonly MemberView[] }) {
  const gaveUp = gaveUpOn(members);
  if (!gaveUp.length) return null;
  const names = gaveUp.map(({ name, why }) => `@${name}: ${why}`).join("; ");
  return (
    <span className="board-rail-report" data-tone="attention" title={names}>
      {" · "}
      {attentionWords(gaveUp.length)}
      <span className="visually-hidden">: {names}</span>
    </span>
  );
}

/** Reads per-role folded groups for a project (`"folded"` legacy sentinel folds all groups). */
function readFoldedGroups(project: string, roles: readonly GroupRole[]): Set<GroupRole> {
  const raw = kept(groupKey(project));
  if (!raw || raw === "open") {
    return new Set();
  }
  if (raw === "folded") {
    return new Set(roles);
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (Array.isArray(parsed)) {
      return new Set(parsed.filter((item): item is GroupRole => typeof item === "string" && roles.includes(item as GroupRole)));
    }
  } catch {
    // Corrupt value: start with all groups open.
  }
  return new Set();
}

type TasksById = ReadonlyMap<string, TaskView>;
type CardData = { byId: TasksById; members: readonly MemberView[]; nowMs: number };

function RetryQuota({ bridge, slug, actions }: { bridge: Bridge; slug: string; actions: BoardActions }) {
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const retry = async () => {
    setBusy(true);
    setProblem(null);
    const result = await ask(bridge, slug, { call: "projectRetryQuota" });
    setBusy(false);
    if (!result.ok) {
      setProblem(result.why);
      return;
    }
    if (result.reply.reply === "quotaRetries") {
      const count = result.reply.requested;
      actions.onSaid?.(count === 0 ? "No quota holds are ready to retry." :
        count === 1 ? "One retry requested." : `${count} retries requested.`);
    }
    actions.onChanged();
  };
  return (
    <div className="quota-retry">
      <button className="quiet-button" type="button" disabled={busy} onClick={() => void retry()}>
        {busy ? "Requesting retries…" : "Retry all"}
      </button>
      {problem ? <span role="alert">{problem}</span> : null}
    </div>
  );
}

function Kanban({ bridge, board, actions }: { bridge: Bridge; board: BoardView; actions: BoardActions }) {
  const byId = useMemo(() => new Map(board.tasks.map((task) => [task.id, task])), [board.tasks]);
  const lanes = lanesOf(board);
  const only = actions.blockedOnly;
  const groups = only
    ? laneGroupsOf(lanes.workers.filter(({ member }) => member.availability.state === "blocked"), [])
    : laneGroupsOf(lanes.workers, lanes.queues);
  const counsels = board.members.filter((member) => member.role === "counsel" && member.availability.state === "blocked");
  const roleKeys = groups.map((group) => group.role);
  // Folded role groups kept per project in this browser. Open at first so work stays in view;
  // each role band folds independently and shows live state marks when folded (CF3 style).
  const [folded, setFolded] = useState<Set<GroupRole>>(() => readFoldedGroups(board.project.slug, roleKeys));
  const [confirmClear, setConfirmClear] = useState(false);
  // Drawn again as a board pause of a member or a slot ends, and as a card's age next reads differently.
  const nowMs = useCardsNow(board.members, board.tasks);
  const cards = { byId, members: board.members, nowMs };
  const { finished, deletable, kept: keptTasks } = partitionFinishedTasks(board.tasks);
  const toggleGroup = (role: GroupRole) => {
    setFolded((was) => {
      const next = new Set(was);
      if (next.has(role)) {
        next.delete(role);
      } else {
        next.add(role);
      }
      keep(groupKey(board.project.slug), JSON.stringify([...next]));
      return next;
    });
  };
  return (
    <>
      {!board.project.paused && !board.project.archived && board.members.some(({ availability }) =>
        availability.state === "blocked" && !availability.retrying && availability.actions?.includes("tryAgain")
      ) ? <RetryQuota key={board.project.slug} bridge={bridge} slug={board.project.slug} actions={actions} /> : null}
      <table className="kanban">
        <thead>
          <tr>
            <th className="kanban-staff" scope="col">
              Team
            </th>
            {COLUMNS.map((column) => (
              <th key={column.state} scope="col" data-state={column.state}>
                {column.title}
                {!only && column.state === "finished" && finished.length > 0 ? (
                  <IconButton
                    className="delete-finished"
                    paths={ICONS.remove}
                    tip="Delete finished tasks"
                    label="Delete finished tasks"
                    onClick={() => setConfirmClear(true)}
                  />
                ) : null}
              </th>
            ))}
          </tr>
        </thead>
      {lanes.chief && (!only || lanes.chief.member.availability.state === "blocked") ? (
        <tbody>
          <ChiefRow bridge={bridge} board={board} lane={lanes.chief} cards={cards} actions={actions} />
        </tbody>
      ) : null}
      {counsels.map((member) => {
        const blockedTiming = blockedTimingWords(member, nowMs, { compact: true });
        return (
          <tbody key={member.name}>
            <tr data-member={member.name} data-role="counsel">
              <th className="row-head" scope="row">
                <span className="row-name">@{member.name}</span>
                <span className="row-meta">
                  {member.isConsensusCoordinator ? "consensus coordinator" : roleName(member.role)} · {memberLine(member)}
                </span>
                <span className="row-status" data-state="cooldown">{memberNow(member, nowMs).text}</span>
                {blockedTiming ? <span className="row-timing">{blockedTiming}</span> : null}
                <RecoveryActions {...{ member, board, bridge, actions }} />
              </th>
              <td colSpan={COLUMNS.length} />
            </tr>
          </tbody>
        );
      })}
      {groups.map((group) => {
        const isFolded = !only && folded.has(group.role);
        const marks = isFolded ? groupMarks(board, group.lanes) : [];
        // A folded band keeps a count of its members' limits. Their names are in the count's tooltip.
        const limits = isFolded ? group.lanes.flatMap(({ member }) => {
          const words = limitWords(member, nowMs);
          return words ? [{ name: member.name, words }] : [];
        }) : [];
        const count = group.lanes.length;
        return (
          <tbody key={group.role} className="role-group" data-group={group.role} data-open={String(!isFolded)}>
            <tr className="group-head">
              <th colSpan={COLUMNS.length + 1} scope="rowgroup">
                <div className="group-line">
                  <button type="button" className="fold-group" disabled={only} aria-expanded={!isFolded} onClick={() => toggleGroup(group.role)}>
                    <Icon paths={ICONS.fold} />
                    <span className="group-name">{group.label}</span>
                    <span className="group-count">
                      {count} {count === 1 ? "member" : "members"}
                    </span>
                  </button>
                  {marks.length > 0 || limits.length > 0 ? (
                    <ul className="group-marks" aria-label={`In ${group.label}`}>
                      {marks.map((one) => (
                        <li key={one.mark} className="group-mark" data-mark={one.mark}>
                          {one.text}
                        </li>
                      ))}
                      <LimitMarks limits={limits} />
                    </ul>
                  ) : null}
                  {isFolded ? group.lanes.map(({ member }) => (
                    <BoardLinks key={member.name} links={boardLinkLabels(member, true)} />
                  )) : null}
                </div>
              </th>
            </tr>
            {isFolded ? null : (
              <>
                {group.queues.map((queue) => (
                  <QueueRow key={queue.tier} queue={queue} cards={cards} actions={actions} />
                ))}
                {group.lanes.map((lane) => (
                  <WorkerRow key={lane.member.name} bridge={bridge} board={board} cards={cards} lane={lane} actions={actions} />
                ))}
              </>
            )}
          </tbody>
        );
      })}
      </table>
      {confirmClear ? (
        <DeleteFinishedDialog
          bridge={bridge}
          slug={board.project.slug}
          finishedCount={finished.length}
          deletable={deletable}
          kept={keptTasks}
          onSaid={actions.onSaid}
          onChanged={actions.onChanged}
          onClose={() => setConfirmClear(false)}
        />
      ) : null}
    </>
  );
}

function DeleteFinishedDialog({
  bridge,
  slug,
  finishedCount,
  deletable,
  kept,
  onSaid,
  onChanged,
  onClose,
}: {
  bridge: Bridge;
  slug: string;
  finishedCount: number;
  deletable: TaskView[];
  kept: KeptTask[];
  onSaid?: ((words: string) => void) | undefined;
  onChanged: () => void;
  onClose: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);

  const confirm = async () => {
    setBusy(true);
    setRefusal(null);
    const answer = await ask(bridge, slug, { call: "tasksDeleteFinished" });
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "tasksDeleted") {
      const count = answer.reply.deleted.length;
      const keptCount = answer.reply.kept.length;
      const base =
        count === 0
          ? "No finished tasks were deleted."
          : count === 1
            ? `Deleted ${answer.reply.deleted[0]}.`
            : `Deleted ${count} finished tasks.`;
      onSaid?.(keptCount > 0 ? `${base} Kept ${keptCount} still referenced by unfinished tasks.` : base);
    } else {
      onSaid?.("Deleted finished tasks.");
    }
    onClose();
    onChanged();
  };

  return (
    <Dialog kind="settings" labelledBy="delete-finished-title" onClose={onClose}>
      <div className="dialog-form">
        <h2 id="delete-finished-title">Delete finished tasks</h2>
        {deletable.length > 0 ? (
          <>
            <p className="dialog-help">
              Delete{" "}
              <strong>
                {deletable.length === 1 ? `1 finished task (${deletable[0]?.id})` : `${deletable.length} finished tasks`}
              </strong>{" "}
              from the board? Includes finished and cancelled tasks in this column.
            </p>
            <p className="dialog-help">
              You won't be able to inspect deleted tasks with <code>task_show</code> or continue from their IDs with <code>after</code>.
              Project files on disk and archived conversation history will <strong>not</strong> be touched.
            </p>
          </>
        ) : finishedCount === 0 ? (
          <p className="dialog-help">No finished tasks remain on the board.</p>
        ) : (
          <p className="dialog-help">
            None of the {finishedCount === 1 ? "1 finished task" : `${finishedCount} finished tasks`} can be deleted yet
            because unfinished tasks still reference {finishedCount === 1 ? "it" : "them"}.
          </p>
        )}
        {kept.length > 0 ? (
          <div className="dialog-kept-block">
            <p className="dialog-help">Kept on the board ({kept.length}):</p>
            <ul className="dialog-kept">
              {kept.map((item) => (
                <li key={item.id}>
                  <code>{item.id}</code> — {item.why}
                </li>
              ))}
            </ul>
          </div>
        ) : null}
        {refusal ? (
          <p className="dialog-refusal" role="alert">
            {refusal}
          </p>
        ) : null}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" disabled={busy} autoFocus onClick={onClose}>
            {deletable.length === 0 ? "Close" : "Cancel"}
          </button>
          {deletable.length > 0 ? (
            <button type="button" className="danger-button" disabled={busy} onClick={() => void confirm()}>
              {busy ? "Deleting…" : "Delete finished"}
            </button>
          ) : null}
        </div>
      </div>
    </Dialog>
  );
}

/** Permanent top Chief lane: the Chief's state, and the tasks that are on no other member's row. */
function ChiefRow({ bridge, board, lane, cards, actions }: { bridge: Bridge; board: BoardView; lane: ChiefLane; cards: CardData; actions: BoardActions }) {
  const now = memberNow(lane.member, cards.nowMs);
  const limit = limitWords(lane.member, cards.nowMs);
  const blockedTiming = blockedTimingWords(lane.member, cards.nowMs, { compact: true });
  return (
    <tr className="chief-lane" data-role="chief">
      <th className="row-head" scope="row">
        <div className="row-title">
          <Lamp state={now.lamp} />
          <span className="row-name">Chief of Staff</span>
        </div>
        <span className="row-meta">Unassigned tasks</span>
        <BoardLinks links={now.links} />
        {limit?.kind === "rate" ? <LimitLines words={limit} className="row-limit" /> : lane.member.availability.state !== "available" ? (
          <span className="row-status" data-state={now.lamp}>{now.text}</span>
        ) : null}
        {blockedTiming ? <span className="row-timing">{blockedTiming}</span> : null}
        <RecoveryActions member={lane.member} {...{ board, bridge, actions }} />
        {now.links ? <MemberHeld member={lane.member} /> : null}
        <LaunchWarningMark warning={lane.member.launchWarning} className="row-held" />
        <MemberNote member={lane.member} />
      </th>
      <CellsOf cells={lane.cells} cards={cards} who="Chief of Staff" actions={actions} />
    </tr>
  );
}

/**
 * A role and tier's shared line, above the members that share it: its tasks are no member's yet,
 * so it has no lamp, no terminal and nothing to start.
 */
function QueueRow({ queue, cards, actions }: { queue: SharedQueue; cards: CardData; actions: BoardActions }) {
  const label = queueLabel(queue);
  return (
    <tr className="shared-queue" data-queue={queue.tier}>
      <th className="row-head" scope="row">
        <div className="row-title">
          <Icon paths={ICONS.stack} />
          <span className="row-name">{label}</span>
        </div>
        <span className="row-meta">First free of {queue.holders.map((name) => `@${name}`).join(", ")}</span>
      </th>
      <CellsOf cells={queue.cells} cards={cards} who={label} actions={actions} />
    </tr>
  );
}

/** The summary covers a single matching pane or a lone link with no screen. */
function rowTerminals(member: MemberView): TerminalSlot[] {
  const slots = taskTerminalSlots(member);
  const otherPane = slots.some((one) => one.paneId !== null && one.paneId !== member.paneId);
  return slots.length > 1 || otherPane ? slots : [];
}

function WorkerRow({
  bridge,
  board,
  cards,
  lane,
  actions,
}: {
  bridge: Bridge;
  board: BoardView;
  cards: CardData;
  lane: Lane;
  actions: BoardActions;
}) {
  const { member } = lane;
  const now = memberNow(member, cards.nowMs);
  const terminals = rowTerminals(member);
  // The oldest task still owns the summary after its pane goes away. A sibling can still have a screen.
  const missingSummary = member.availability.state === "available" && !member.running && member.paneId === null && (member.off ?? "ended") === "ended" &&
    terminals.some((one) => one.paneId !== null);
  const summaryLinks = now.links?.filter((link) => !terminals.some((one) => one.task === link.task));
  const heldBelow = terminals.some((one) => one.paneId === member.paneId && one.held === member.held);
  // Of several terminals each line says its own; the row speaks for a single one.
  const launchWarning = terminals.length > 0 ? undefined : member.terminals[0]?.launchWarning;
  const limit = limitWords(member, cards.nowMs);
  const blockedTiming = blockedTimingWords(member, cards.nowMs, { compact: true });
  const { problem, busy, stopOrStart } = useStopStart(bridge, board.project.slug, member.name, actions.onChanged);
  const isShown = actions.shown.includes(member.name);
  // Both Start and Try again ask the host to start the whole member.
  const canRequestStart = member.availability.state !== "blocked" && member.availability.state !== "stopping" && !board.project.paused && !restartPending(member) && member.off !== "starting";
  const startable =
    canRequestStart &&
    !member.running &&
    (member.stopped || member.off === "ended" || heldBesideLink(member) !== null);
  // From the host's facts: a held task, a refused seat, a live rate error, or the board's own
  // pause. After the person's Stop, Start is the one button.
  const retry = canRequestStart && !member.stopped ? (limit?.retry ?? null) : null;
  const label = roleName(member.role);
  return (
    <tr
      data-shade={lane.shade}
      data-role={effectiveRole(member.role)}
      data-member={member.name}
    >
      <th className="row-head" scope="row">
        <div className="row-title">
          <Lamp state={missingSummary ? "unknown" : now.lamp} />
          <span className="row-name">@{member.name}</span>
          {member.unread > 0 ? (
            <span className="row-unread" title="Unread board messages">
              {member.unread} unread
            </span>
          ) : null}
        </div>
        {/* The role it works as. What it was hired as, where that differs, is a tip: Thread settings shows it. */}
        <span className="row-meta" title={hiredAs(member) ? HIRED_AS_ADVISOR_TIP : undefined}>
          {member.tier ? `${member.tier} ${label}` : label} · {memberLine(member)}
        </span>
        {runsNow(member) ? <span className="row-runs">{runsNow(member)}</span> : null}
        {missingSummary ? null : (
          <span className="row-status" data-state={now.lamp}>
            {now.text}
          </span>
        )}
        {blockedTiming ? <span className="row-timing">{blockedTiming}</span> : null}
        <BoardLinks links={summaryLinks} />
        {limit?.kind === "rate" ? <LimitLines words={limit} className="row-limit" /> : null}
        <RecoveryActions {...{ member, board, bridge, actions }} />
        {heldBelow ? null : <MemberHeld member={member} />}
        <LaunchWarningMark warning={launchWarning} className="row-held" />
        <MemberNote member={member} />
        <MemberTerminals member={member} terminals={terminals} onShow={(task) => actions.onShowTerminal(member.name, task)} />
        {unsaid(problem, member) ? <span className="row-refused">{unsaid(problem, member)}</span> : null}
        <div className="row-tools">
          {isShown ? (
            <IconButton paths={ICONS.hide} tip="Hide terminal" label={`Hide @${member.name}'s terminal`} onClick={() => actions.onHideTerminal(member.name)} />
          ) : (
            <IconButton paths={ICONS.show} tip="Show terminal" label={`Show @${member.name}'s terminal`} onClick={() => actions.onShowTerminal(member.name)} />
          )}
          {retry ? (
            <TryAgain member={member.name} name={retry} disabled={busy} onClick={() => void stopOrStart("memberStart")} />
          ) : startable ? (
            <button type="button" className="quiet-button" disabled={busy} onClick={() => void stopOrStart("memberStart")}>
              Start
            </button>
          ) : null}
        </div>
      </th>
      <CellsOf cells={lane.cells} cards={cards} who={`@${member.name}`} holder={member} actions={actions} />
    </tr>
  );
}

/**
 * Why a member is not getting on. For a running member it is a message held back; for one with
 * no terminal it is the board's own sentence, which says what to do.
 */
export function MemberHeld({ member, whole = member }: { member: MemberView; whole?: MemberView }) {
  const held = heldBesideLink(member, whole);
  if (!held) {
    return null;
  }
  return <span className="row-held">{member.running ? "Held: " : ""}{holdWords(held)}</span>;
}

/** Show each listed task's activity, holds and launch warning. Pressing its line reveals its card in the dock. */
export function MemberTerminals({ member, terminals = rowTerminals(member), onShow }: {
  member: MemberView; terminals?: TerminalSlot[]; onShow: (task: string) => void;
}) {
  if (terminals.length === 0) {
    return null;
  }
  return (
    <ul className="row-terminals" aria-label={`@${member.name}'s terminals`}>
      {terminals.map((terminal) => {
        const task = terminal.task ?? "";
        const shown = asTerminal(member, terminal);
        const now = memberNow(shown);
        return (
          <li key={task}>
            <button type="button" className="row-terminal" title={`Show ${task}'s terminal${shown.paneId ? "" : " status"}`} onClick={() => onShow(task)}>
              <Lamp state={now.lamp} />
              <span className="row-terminal-task">{task}</span>
              <span className="row-terminal-now">{now.text}</span>
            </button>
            <BoardLinks links={now.links} />
            <MemberHeld member={shown} whole={member} />
            <LaunchWarningMark warning={shown.launchWarning} className="row-held" />
          </li>
        );
      })}
    </ul>
  );
}

function CellsOf({ cells, cards, who, holder, actions }: { cells: Cells; cards: CardData; who: string; holder?: MemberView | undefined; actions: BoardActions }) {
  return (
    <>
      {COLUMNS.map((column) => {
        const cell = cellOf(cells[column.state]);
        return (
          <td key={column.state} data-state={column.state} data-label={column.title}>
            {cell.kind === "stack" ? (
              <button type="button" className="stack" onClick={() => actions.onOpenStack(`${column.title} · ${who}`, cell.tasks)}>
                <Icon paths={ICONS.stack} />
                <span className="stack-count">{cell.tasks.length}</span>
                <span className="visually-hidden">tasks: open the list</span>
                <StackOutcomes tasks={cell.tasks} />
              </button>
            ) : cell.tasks.length > 0 ? (
              <ul className="cards">
                {cell.tasks.map((task) => (
                  <li key={task.id}>
                    <TaskCard
                      task={task}
                      byId={cards.byId}
                      holder={holder}
                      slotWait={restingCardWords(task, cards.members, cards.nowMs)}
                      nowMs={cards.nowMs}
                      onOpen={() => actions.onOpenTask(task)}
                    />
                    {holder && hasTerminal(holder, task) ? (
                      <span className="card-terminal">
                        <IconButton paths={ICONS.show} tip="Show terminal" label={`Show ${task.id}'s terminal`} onClick={() => actions.onShowTerminal(holder.name, task.id)} />
                      </span>
                    ) : null}
                  </li>
                ))}
              </ul>
            ) : null}
          </td>
        );
      })}
    </>
  );
}

/** A stack hides its cards' badges: how many of its tasks came out short of a success, of each kind. */
function StackOutcomes({ tasks }: { tasks: readonly TaskView[] }) {
  return (["blocked", "partial"] as const).map((outcome) => {
    const count = tasks.filter((task) => shortfall(task) === outcome).length;
    return count > 0 ? (
      <span key={outcome} className="outcome-badge" data-outcome={outcome}>
        <span className="visually-hidden">, </span>
        {count} {outcome}
      </span>
    ) : null;
  });
}

/** Whether a task has a terminal of its own: one of its holder's, a member that takes tasks. */
export function hasTerminal(holder: MemberView, task: TaskView): boolean {
  return taskTerminals(holder).some((terminal) => terminal.task === task.id);
}

/**
 * A task on the board: its number in the colour of its state, how long an unfinished one has been
 * in that state, and its result when it has one. An outcome short of a success is badged beside
 * its result or its state; a success says nothing.
 */
export function TaskCard({ task, byId, holder, slotWait, nowMs, onOpen }: {
  task: TaskView; byId?: TasksById; holder?: MemberView | null | undefined;
  /** What holds its slot while it waits in line (`restingCardWords`). */
  slotWait?: string | null;
  nowMs: number; onOpen: () => void;
}) {
  const route = task.assignee || task.routed ? null : "unassigned";
  const age = taskAge(task, nowMs);
  // The refused attempt it carries: where a moved task came from, or what holds one in place.
  const refusal = taskRefusalWords(task, nowMs);
  const needs = byId && cardNeeds(task, byId);
  const showMark = task.state === "waiting" || task.state === "lined" || task.state === "cancelled";
  // A done task's outcome heads its result; any other's ends its mark, or stands in its place.
  const outcome = shortfall(task);
  const marked = task.state === "done" ? null : outcome;
  return (
    <button type="button" className="card" data-state={task.state} data-hold={refusal?.onHold ? "true" : undefined} onClick={onOpen}>
      <span className="card-head">
        <span className="card-number">{task.id}</span>
        {age ? (
          <span className="card-age" title={age.title}>
            {age.text}
          </span>
        ) : null}
      </span>
      <span className="card-title">{task.title}</span>
      {route ? <span className="card-route">{route}</span> : null}
      {showMark || marked ? (
        <span className="card-mark">
          {showMark ? stateWords(task, holder, needs?.shown) : null}
          {showMark && marked ? " " : null}
          <OutcomeBadge outcome={marked} />
          {slotWait ? <span className="card-resting">{slotWait}</span> : null}
        </span>
      ) : null}
      {refusal ? (
        <span className="card-refusal" data-tone={refusal.onHold ? "hold" : "neutral"}>
          <Words parts={refusal.card} />
        </span>
      ) : null}
      {task.state === "done" ? (
        <span className="card-result">
          <OutcomeBadge outcome={outcome} />
          {outcome ? " " : null}
          {task.result ?? "Done"}
        </span>
      ) : null}
      {needs ? (
        <span className="card-needs">
          needs{" "}
          {needs.shown.map((id, index) => (
            <span key={id} data-held={needs.held.get(id)}>
              <span className="card-need-id">{id}</span>
              {needs.held.has(id) ? ` (${needs.held.get(id)})` : null}
              {index < needs.shown.length - 1 ? ", " : null}
            </span>
          ))}
          {needs.more > 0 ? ` +${needs.more}` : null}
        </span>
      ) : null}
    </button>
  );
}
