import { useState } from "react";
import type { MemberView } from "../bindings/MemberView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { TerminalPane } from "../terminal/TerminalPane";
import { LimitLines, TryAgain } from "./Cooldowns";
import { useCooldownNow, useStopStart } from "./hooks";
import { MemberNote } from "./MemberNote";
import { Icon, ICONS, IconButton, Lamp, type TabPanel } from "./parts";
import { HistoryDialog, SwitchDialog } from "./ProjectDialogs";
import { RecoveryActions, type RecoveryContext } from "./RecoveryActions";
import { effectiveRole, outlivesTasks, takesTasks } from "./roles";
import {
  asTerminal, blockedTimingWords, heldBesideLink, holdWords, limitPlain, limitWords, linkNeedsAttention, memberLine, memberNow, type MoveWords,
  notRunningWords, pendingSwitchWords, restartPending, runsNow, SWITCH_NOW_CONSEQUENCES, switchOutcomeWords, taskTerminalSlots,
  type TerminalSlot, terminalTitle, unsaid,
} from "./words";

/** A card in a terminal column: a member's one terminal, or one task's terminal of a taking member. */
export interface Card {
  /** Stable key: the member's name, or `<member> · <T-n>` for a task's terminal. */
  key: string;
  member: MemberView;
  terminal: TerminalSlot | null;
}

/** Cards for `members` in order: one per standing seat; one per task terminal for taking members. */
export function cardsOf(members: MemberView[]): Card[] {
  return members.flatMap((member): Card[] => {
    const terminals = takesTasks(member.role) ? taskTerminalSlots(member) : [];
    if (terminals.length === 0) {
      return [{ key: member.name, member, terminal: null }];
    }
    return terminals.map((terminal) => ({ key: `${member.name} · ${terminal.task}`, member, terminal }));
  });
}

/** Key of the requested card (task-specific when `task` matches, otherwise the member's first card). */
export function cardAsked(cards: Card[], member: string, task: string | null): string {
  const asked = cards.find((card) => card.member.name === member && card.terminal?.task === task && task !== null);
  return (asked ?? cards.find((card) => card.member.name === member))?.key ?? member;
}

/** A note in a card's head the person can dismiss, drawn as `MemberNote` draws one. */
function CardNote({ text, tone, label, onDismiss }: { text: string; tone?: MoveWords["tone"]; label: string; onDismiss: () => void }) {
  const bad = tone === "bad";
  return (
    <span className={bad ? "row-note terminal-note" : "row-note"} role={bad ? "alert" : "note"} data-tone={tone}>
      <span className="row-note-text">{text}</span>
      <button type="button" className="note-dismiss" aria-label={label} title="Dismiss note" onClick={onDismiss}>
        ×
      </button>
    </span>
  );
}

/**
 * One terminal card: identity, live status lamp, actions (`Switch`, which is also where a new
 * session on the same model is started, `History`, `Stop` on all but the Chief, whose terminal
 * ends with its project's Close, `Hide` on revealed workers), dismissible `MemberNote`,
 * dismissible switch and input notes, and mounted `TerminalPane`.
 */
export function TerminalCard({
  bridge,
  project,
  paused = false,
  closed = false,
  archived = false,
  member: whole,
  counsels,
  terminal = null,
  since,
  hostId,
  bootId,
  isRemote,
  lit,
  collapsed = false,
  panel,
  onToggleCollapse,
  onKeys,
  onHide,
  onChanged,
  recovery,
}: {
  bridge: Bridge;
  project: string;
  paused?: boolean | undefined;
  closed?: boolean | undefined;
  /** Archived, and so paused: restored (to closed) before it is resumed. */
  archived?: boolean | undefined;
  member: MemberView;
  /** Active Counsel seats on the board; enables explicit copy-to-Counsel from History (`ITCS-03`). */
  counsels?: MemberView[] | undefined;
  terminal?: TerminalSlot | null;
  since: number;
  hostId?: string | undefined;
  bootId?: string | undefined;
  isRemote?: boolean | undefined;
  lit: boolean;
  collapsed?: boolean | undefined;
  /** Shown by a tab: while another is looked at it is not drawn, and its terminal stays mounted and attached. */
  panel?: TabPanel | undefined;
  onToggleCollapse?: (() => void) | undefined;
  onKeys: () => void;
  onHide?: (() => void) | undefined;
  onChanged: () => void;
  recovery?: RecoveryContext | undefined;
}) {
  const member = terminal ? asTerminal(whole, terminal) : whole;
  const task = terminal?.task ?? null;
  const isChief = member.role === "chief";
  const isCounsel = member.role === "counsel";
  const standing = outlivesTasks(member.role);
  const [switching, setSwitching] = useState(false);
  const [switchSaid, setSwitchSaid] = useState<MoveWords | null>(null);
  const [confirmSwitchNow, setConfirmSwitchNow] = useState(false);
  const [switchNowBusy, setSwitchNowBusy] = useState(false);
  const [reading, setReading] = useState(false);
  // What did not go into a pane, kept with that pane: on another pane, or none, it is not shown.
  const [notSent, setNotSent] = useState<{ paneId: string; text: string } | null>(null);
  const [stopping, setStopping] = useState(false);
  const { problem, busy, stopOrStart } = useStopStart(bridge, project, member.name, onChanged);
  // Drawn again once, as the board's own pause of it ends: nothing counts down, and a usage,
  // credit or rate limit sets no timer.
  const nowMs = useCooldownNow([member]);
  // This card's own limit: its task's, or the member's pause. Another task's is on that task's card.
  const limit = limitWords(member, nowMs);
  const blocked = whole.availability.state === "blocked" ? whole.availability : null;
  const memberBlocked = blocked !== null;
  // Recovery controls belong only to standing seats, unbound blocks, or the matching blocked task.
  const cardBlocked =
    blocked !== null && (task === null || blocked.task === undefined || blocked.task === task);
  const statusBlocked = member.availability.state === "blocked";

  const now = memberNow(member, nowMs, collapsed);
  const held = heldBesideLink(member, whole);
  // The Board announces each change. Counsel has no Board row of its own.
  const links = now.links?.map((link) => (
    <span
      key={link.task ?? "seat"}
      className={linkNeedsAttention(link) ? "terminal-note" : "terminal-status"}
      data-board-link={link.state}
      role={isCounsel ? "status" : undefined}
    >
      {link.words}
    </span>
  ));
  // A card shows one task, but Start acts on all of the member's tasks.
  const [what, why] = notRunningWords(member, paused, whole, { archived, closed });
  const canStart =
    !memberBlocked && whole.availability.state !== "stopping" && !paused &&
    !member.running &&
    member.off !== "starting" &&
    !restartPending(whole) &&
    (member.stopped || member.off === "ended" || held !== null);
  const retry = !memberBlocked && !paused && !member.stopped && member.off !== "stopped" && member.off !== "starting" && !restartPending(whole)
    ? (limit?.retry ?? null)
    : null;
  const pendingText = pendingSwitchWords(member);
  const canSwitchNow = member.pendingSwitch !== undefined;
  const runSwitchNow = async () => {
    if (!canSwitchNow || switchNowBusy) {
      return;
    }
    setSwitchNowBusy(true);
    setSwitchSaid(null);
    const skipHistory = member.pendingSwitch?.skipHistory ?? false;
    const answer = await ask(bridge, project, { call: "memberSwitchNow", name: member.name });
    setSwitchNowBusy(false);
    setConfirmSwitchNow(false);
    if (!answer.ok) {
      setSwitchSaid({ tone: "bad", text: answer.why });
      return;
    }
    if (answer.reply.reply === "memberSwitched") {
      const switched = answer.reply.member;
      const start = answer.reply.start;
      const isDeferred = start?.kind === "deferred" || (start === undefined && Boolean(switched.pendingSwitch || switched.switchingTo));
      setSwitchSaid(isDeferred ? null : switchOutcomeWords(switched, start, { skipHistory }));
    }
    onChanged();
  };
  const tryAgain = retry ? (
    <TryAgain member={member.name} name={retry} disabled={busy} onClick={() => void stopOrStart("memberStart")} />
  ) : null;
  const title = isChief ? "Chief of Staff" : task !== null ? terminalTitle(member, task) : `@${member.name}`;
  const all = task !== null && taskTerminalSlots(whole).length > 1;
  const canHide = !isChief && !isCounsel && onHide !== undefined;
  const paneId = member.paneId;
  const notSentNow = notSent !== null && paneId !== null && notSent.paneId === paneId ? notSent.text : null;
  // Hide the header Switch button whenever the pane-less recovery panel renders Switch harness
  // (collapsed cards hide all header buttons and the off panel uniformly in dock.css until expanded).
  const canRenderRecovery =
    !paused &&
    !archived &&
    cardBlocked &&
    recovery !== undefined &&
    !recovery.board.project.paused &&
    !recovery.board.project.archived &&
    !whole.stopped &&
    blocked !== null &&
    !blocked.retrying &&
    Boolean(blocked.actions?.length);
  const recoveryShowsSwitch =
    paneId === null &&
    canRenderRecovery &&
    Boolean(blocked?.actions?.includes("switch")) &&
    (outlivesTasks(whole.role) || Boolean(recovery?.actions.onTeamSettings));
  const blockedTiming =
    cardBlocked &&
    !paused &&
    !archived &&
    !member.stopped &&
    member.off !== "paused" &&
    member.off !== "stopped" &&
    !restartPending(whole) &&
    !member.boardLinks?.length
      ? blockedTimingWords(member, nowMs)
      : null;

  return (
    <article
      className="terminal-card"
      data-role={effectiveRole(member.role)}
      data-member={member.name}
      data-task={task ?? undefined}
      data-focused={lit ? "true" : undefined}
      data-collapsed={collapsed ? "true" : undefined}
      style={panel?.hidden ? { display: "none" } : undefined}
      aria-label={panel ? undefined : `${title}'s terminal`}
      {...(panel ? { role: "tabpanel", id: panel.id, "aria-labelledby": panel.labelledBy } : {})}
      onFocusCapture={onKeys}
    >
      <header
        className="terminal-head"
        onDoubleClick={
          onToggleCollapse
            ? (event) => {
                if ((event.target as HTMLElement).closest("button")) return;
                onToggleCollapse();
              }
            : undefined
        }
      >
        {onToggleCollapse ? (
          <button
            type="button"
            className="terminal-fold"
            aria-expanded={!collapsed}
            aria-label={collapsed ? `Expand ${title}` : `Collapse ${title}`}
            title={collapsed ? `Expand ${title}` : `Collapse ${title}`}
            onClick={onToggleCollapse}
          >
            <Icon paths={ICONS.fold} />
          </button>
        ) : null}
        <Lamp state={now.lamp} />
        <span className="terminal-name">{title}</span>
        {isCounsel ? (
          <span className="terminal-chip" data-tone="counsel" title={`${member.isConsensusCoordinator ? "Consensus Coordinator" : "Private advisor"}; project stays read-only. Drafts to Chief wait for your approval.`}>
            {member.isConsensusCoordinator ? "Coordinator" : "Counsel"}
          </span>
        ) : null}
        {onToggleCollapse ? (
          <span className="terminal-collapsed-status" data-state={now.lamp} data-blocked={statusBlocked ? "true" : undefined}>
            {now.text}
          </span>
        ) : null}
        {collapsed ? links : null}
        {collapsed && limit?.kind === "rate" ? (
          // Folded to its head: the one fact, in amber only while on hold, with the rest in its tip.
          <span className={limit.onHold ? "terminal-note" : "terminal-meta"} data-limit={limit.kind} title={limitPlain(limit)}>
            {limit.heading}
          </span>
        ) : null}
        <span className="terminal-tools">
          {member.unread > 0 ? (
            <span className="terminal-chip" data-tone="unread" title="Unread board messages">
              {member.unread} unread
            </span>
          ) : null}
          {standing &&
          (whole.availability.state !== "blocked" || whole.availability.actions?.includes("switch")) &&
          !recoveryShowsSwitch ? (
            <button
              type="button"
              className="quiet-button"
              title={`Switch ${title} to another harness or model, or start a new session on this one`}
              onClick={() => {
                setConfirmSwitchNow(false);
                setSwitching(true);
              }}
            >
              Switch
            </button>
          ) : null}
          <button
            type="button"
            className="quiet-button"
            title={`View ${title}'s saved conversation history`}
            onClick={() => setReading(true)}
          >
            History
          </button>
          {/* With no screen at all, the panel below holds the one button. */}
          {member.running || (member.paneId !== null && !canStart) ? tryAgain : null}
          {member.running && !isChief ? (
            stopping ? (
              <>
                <button
                  type="button"
                  className="danger-button"
                  disabled={busy}
                  title="End this terminal immediately"
                  onClick={() => {
                    setStopping(false);
                    void stopOrStart("memberStop");
                  }}
                >
                  Yes, stop
                </button>
                <button type="button" className="quiet-button" onClick={() => setStopping(false)}>
                  Cancel
                </button>
              </>
            ) : (
              <button
                type="button"
                className="quiet-button"
                title={all ? `Stop all of @${member.name}'s terminals until manually started` : "Stop this terminal until manually started"}
                onClick={() => setStopping(true)}
              >
                Stop
              </button>
            )
          ) : canStart && member.paneId && retry ? (
            tryAgain
          ) : canStart && member.paneId ? (
            // The pane ended and is kept on screen: Start is here, as the off panel is not (`R4`).
            <button
              type="button"
              className="quiet-button"
              disabled={busy}
              title={`Start ${title} again`}
              onClick={() => void stopOrStart("memberStart")}
            >
              Start
            </button>
          ) : null}
          {canHide ? (
            all ? (
              <IconButton paths={ICONS.hide} tip="Hide terminals" label={`Hide @${member.name}'s terminals`} onClick={onHide} />
            ) : (
              <IconButton paths={ICONS.hide} tip="Hide terminal" label={`Hide ${title}'s terminal`} onClick={onHide} />
            )
          ) : null}
        </span>
        <div className="terminal-about">
          <span className="terminal-status" data-state={now.lamp} data-blocked={statusBlocked ? "true" : undefined}>
            {now.text}
          </span>
          <span className="terminal-meta">{runsNow(member) ?? memberLine(member)}</span>
          {runsNow(member) ? <span className="terminal-meta">{memberLine(member)}</span> : null}
          {collapsed ? null : links}
          {limit?.kind === "rate" ? <LimitLines words={limit} className="terminal-limit" /> : null}
          {held && (member.running || (now.links && member.paneId)) ? <span className="terminal-note">Held: {holdWords(held)}</span> : null}
          <MemberNote member={member} />
          {notSentNow ? (
            <span className="terminal-note" data-tone="bad">
              {notSentNow}{" "}
              <button type="button" className="note-dismiss" aria-label={`Dismiss input problem for ${title}`} title="Dismiss note" onClick={() => setNotSent(null)}>
                ×
              </button>
            </span>
          ) : null}
          {pendingText ? (
            <span className="terminal-note terminal-switch-wait">
              <span className="terminal-switch-wait-text">{pendingText}</span>
              {canSwitchNow && !confirmSwitchNow ? (
                <button
                  type="button"
                  className="quiet-button terminal-switch-now"
                  disabled={switchNowBusy}
                  onClick={() => setConfirmSwitchNow(true)}
                >
                  Switch now…
                </button>
              ) : null}
              {canSwitchNow && confirmSwitchNow ? (
                <span className="terminal-switch-confirm" role="group" aria-label={`Confirm immediate switch for ${title}`}>
                  <span className="terminal-switch-consequences">{SWITCH_NOW_CONSEQUENCES}</span>
                  <span className="terminal-switch-confirm-actions">
                    <button
                      type="button"
                      className="danger-button"
                      disabled={switchNowBusy}
                      onClick={() => void runSwitchNow()}
                    >
                      {switchNowBusy ? "Switching…" : "Yes, switch now"}
                    </button>
                    <button
                      type="button"
                      className="quiet-button"
                      disabled={switchNowBusy}
                      onClick={() => setConfirmSwitchNow(false)}
                    >
                      Cancel
                    </button>
                  </span>
                </span>
              ) : null}
            </span>
          ) : null}
          {switchSaid ? (
            <CardNote text={switchSaid.text} tone={switchSaid.tone} label={`Dismiss switch note for ${title}`} onDismiss={() => setSwitchSaid(null)} />
          ) : null}
          {unsaid(problem, member) ? <span className="terminal-note" data-tone="bad">{unsaid(problem, member)}</span> : null}
        </div>
      </header>
      {switching ? (
        <SwitchDialog
          bridge={bridge}
          project={project}
          member={member}
          onSaid={(words, tone) => {
            setSwitchSaid({ text: words, tone: tone ?? "ok" });
            onChanged();
          }}
          // Put off to the turn's end: `member.switchingTo` says so above while it waits, so no
          // words are kept to show once it is done, and an earlier switch's note goes too.
          onDeferred={() => {
            setSwitchSaid(null);
            onChanged();
          }}
          onClose={() => setSwitching(false)}
        />
      ) : null}
      {reading ? <HistoryDialog bridge={bridge} project={project} member={member} counsels={counsels} onClose={() => setReading(false)} /> : null}
      {paneId ? (
        <TerminalPane
          bridge={bridge}
          paneId={paneId}
          since={since}
          hostId={hostId}
          bootId={bootId}
          isRemote={isRemote}
          onNotSent={(text) => setNotSent({ paneId, text })}
          onSent={() => setNotSent(null)}
        />
      ) : (
        <div className="terminal-off">
          <div className="terminal-off-what">{what}</div>
          <div className="terminal-off-why">{why}</div>
          {blockedTiming ? <div className="terminal-off-meta">{blockedTiming}</div> : null}
          {!paused && !archived && cardBlocked && recovery ? (
            <RecoveryActions member={whole} board={recovery.board} bridge={bridge} actions={recovery.actions} />
          ) : retry ? (
            <TryAgain member={member.name} name={retry} className="primary-button" disabled={busy} onClick={() => void stopOrStart("memberStart")} />
          ) : canStart ? (
            <button type="button" className="primary-button" disabled={busy} onClick={() => void stopOrStart("memberStart")}>
              Start
            </button>
          ) : null}
        </div>
      )}
    </article>
  );
}
