import { useState } from "react";
import type { MemberView } from "../bindings/MemberView";
import type { TerminalView } from "../bindings/TerminalView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { TerminalPane } from "../terminal/TerminalPane";
import { useStopStart } from "./hooks";
import { MemberNote } from "./MemberNote";
import { Icon, ICONS, IconButton, Lamp } from "./parts";
import { HistoryDialog, SwitchDialog } from "./ProjectDialogs";
import { hasOwnHands, outlivesTasks, takesTasks } from "./roles";
import { asTerminal, memberLine, memberNow, notRunningWords, runsNow, taskTerminals, terminalTitle, unsaid } from "./words";

/** A card in a terminal column: a member's one terminal, or one task's terminal of a taking member. */
export interface Card {
  /** Stable key: the member's name, or `<member> · <T-n>` for a task's terminal. */
  key: string;
  member: MemberView;
  terminal: TerminalView | null;
}

/** Cards for `members` in order: one per standing seat; one per task terminal for taking members. */
export function cardsOf(members: MemberView[]): Card[] {
  return members.flatMap((member): Card[] => {
    const terminals = takesTasks(member.role) ? taskTerminals(member) : [];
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
function CardNote({ text, label, onDismiss }: { text: string; label: string; onDismiss: () => void }) {
  return (
    <span className="row-note" role="note">
      <span className="row-note-text">{text}</span>
      <button type="button" className="note-dismiss" aria-label={label} title="Dismiss note" onClick={onDismiss}>
        ×
      </button>
    </span>
  );
}

/**
 * One terminal card: identity, live status lamp, actions (`Own hands` on Chief only, `Switch`,
 * `New session`, `History`, `Stop`, `Hide` on revealed Leads and workers), dismissible `MemberNote`,
 * dismissible session, switch and input notes, and mounted `TerminalPane`.
 */
export function TerminalCard({
  bridge,
  project,
  paused = false,
  member: whole,
  terminal = null,
  hidden = false,
  since,
  hostId,
  bootId,
  isRemote,
  lit,
  collapsed = false,
  onToggleCollapse,
  onKeys,
  onHide,
  onChanged,
}: {
  bridge: Bridge;
  project: string;
  paused?: boolean | undefined;
  member: MemberView;
  terminal?: TerminalView | null;
  /** CSS-hides unshown running Lead cards without unmounting `TerminalPane` (`#17`, `#30`). */
  hidden?: boolean | undefined;
  since: number;
  hostId?: string | undefined;
  bootId?: string | undefined;
  isRemote?: boolean | undefined;
  lit: boolean;
  collapsed?: boolean | undefined;
  onToggleCollapse?: (() => void) | undefined;
  onKeys: () => void;
  onHide?: (() => void) | undefined;
  onChanged: () => void;
}) {
  const member = terminal ? asTerminal(whole, terminal) : whole;
  const task = terminal?.task ?? null;
  const isChief = member.role === "chief";
  const isCounsel = member.role === "counsel";
  const standing = outlivesTasks(member.role) && member.backupOf === null;
  const canOwnHands = hasOwnHands(member.role) && member.backupOf === null;
  const [handsProblem, setHandsProblem] = useState<string | null>(null);
  const [switching, setSwitching] = useState(false);
  const [switchSaid, setSwitchSaid] = useState<string | null>(null);
  const [confirmNewSession, setConfirmNewSession] = useState(false);
  const [sessionBusy, setSessionBusy] = useState(false);
  const [sessionNote, setSessionNote] = useState<string | null>(null);
  const [sessionProblem, setSessionProblem] = useState<string | null>(null);
  const [reading, setReading] = useState(false);
  // What did not go into a pane, kept with that pane: on another pane, or none, it is not shown.
  const [notSent, setNotSent] = useState<{ paneId: string; text: string } | null>(null);
  const [stopping, setStopping] = useState(false);
  const { problem, busy, stopOrStart } = useStopStart(bridge, project, member.name, onChanged);

  const turnHands = async () => {
    setHandsProblem(null);
    const answer = await ask(bridge, project, { call: "memberHands", name: member.name, own_hands: !member.ownHands });
    if (answer.ok) {
      onChanged();
    } else {
      setHandsProblem(answer.why);
    }
  };

  const startNewSession = async () => {
    setConfirmNewSession(false);
    setSessionBusy(true);
    setSessionProblem(null);
    setSessionNote(null);
    setSwitchSaid(null);
    const answer = await ask(bridge, project, { call: "memberNewSession", name: member.name });
    setSessionBusy(false);
    if (!answer.ok) {
      setSessionProblem(answer.why);
      return;
    }
    if (answer.reply.reply === "memberSwitched") {
      setSessionNote(
        answer.reply.member.switchingTo
          ? "Starting a new session once this turn ends."
          : "Started a fresh session; earlier conversation saved in History.",
      );
    }
    onChanged();
  };

  const now = memberNow(member);
  const [what, why] = notRunningWords(member, paused);
  const canStart =
    !paused &&
    !member.running &&
    (member.role === "lead" && member.backupOf === null
      ? member.stopped || member.off === "ended" || member.off === "ready" || member.held !== null
      : member.stopped || member.off === "ended" || member.held !== null);
  const title = isChief ? "Chief of Staff" : task !== null ? terminalTitle(member, task) : `@${member.name}`;
  const all = task !== null && taskTerminals(whole).length > 1;
  const canHide = !isChief && !isCounsel && onHide !== undefined;
  const paneId = member.paneId;
  const notSentNow = notSent !== null && paneId !== null && notSent.paneId === paneId ? notSent.text : null;

  return (
    <article
      className="terminal-card"
      data-role={member.role}
      data-member={member.name}
      data-task={task ?? undefined}
      data-focused={lit ? "true" : undefined}
      data-collapsed={collapsed ? "true" : undefined}
      hidden={hidden || undefined}
      aria-label={`${title}'s terminal`}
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
          <span className="terminal-chip" data-tone="counsel" title="Private read-only advisor. Drafts to Chief wait for your approval.">
            Counsel
          </span>
        ) : null}
        {onToggleCollapse ? (
          <span className="terminal-collapsed-status" data-state={now.lamp}>
            {now.text}
          </span>
        ) : null}
        <span className="terminal-tools">
          {member.unread > 0 ? (
            <span className="terminal-chip" data-tone="unread" title="Unread board messages">
              {member.unread} unread
            </span>
          ) : null}
          {canOwnHands ? (
            <button
              type="button"
              role="switch"
              aria-checked={member.ownHands}
              className="quiet-button hands-switch"
              title="On: does the work directly. Off: delegates work as board tasks."
              onClick={() => void turnHands()}
            >
              {member.ownHands ? "Own hands: on" : "Own hands: off"}
            </button>
          ) : null}
          {standing ? (
            <button
              type="button"
              className="quiet-button"
              title={`Switch ${title} to another harness or model with a handover`}
              onClick={() => setSwitching(true)}
            >
              Switch
            </button>
          ) : null}
          {standing ? (
            confirmNewSession ? (
              <>
                <button
                  type="button"
                  className="primary-button"
                  disabled={sessionBusy}
                  aria-label={`Confirm new session for ${member.name}`}
                  onClick={() => void startNewSession()}
                >
                  Yes, new session
                </button>
                <button type="button" className="quiet-button" onClick={() => setConfirmNewSession(false)}>
                  Cancel
                </button>
              </>
            ) : (
              <button
                type="button"
                className="quiet-button"
                disabled={sessionBusy}
                title={`Start a fresh session for ${title} on its current harness and model`}
                onClick={() => setConfirmNewSession(true)}
              >
                New session
              </button>
            )
          ) : null}
          <button
            type="button"
            className="quiet-button"
            title={`View ${title}'s saved conversation history`}
            onClick={() => setReading(true)}
          >
            History
          </button>
          {member.running ? (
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
          <span className="terminal-status" data-state={now.lamp}>
            {now.text}
          </span>
          <span className="terminal-meta">{runsNow(member) ?? memberLine(member)}</span>
          {runsNow(member) ? <span className="terminal-meta">{memberLine(member)}</span> : null}
          {member.held && member.running ? <span className="terminal-note">Held: {member.held}</span> : null}
          <MemberNote member={member} />
          {notSentNow ? (
            <span className="terminal-note" data-tone="bad">
              {notSentNow}{" "}
              <button type="button" className="note-dismiss" aria-label={`Dismiss input problem for ${title}`} title="Dismiss note" onClick={() => setNotSent(null)}>
                ×
              </button>
            </span>
          ) : null}
          {handsProblem ? <span className="terminal-note" data-tone="bad">{handsProblem}</span> : null}
          {sessionProblem ? <span className="terminal-note" data-tone="bad">{sessionProblem}</span> : null}
          {member.switchingTo ? (
            <span className="terminal-note">Switching to {member.switchingTo} after this turn</span>
          ) : switchSaid ? (
            <CardNote text={switchSaid} label={`Dismiss switch note for ${title}`} onDismiss={() => setSwitchSaid(null)} />
          ) : sessionNote ? (
            <CardNote text={sessionNote} label={`Dismiss new session note for ${title}`} onDismiss={() => setSessionNote(null)} />
          ) : null}
          {unsaid(problem, member) ? <span className="terminal-note" data-tone="bad">{unsaid(problem, member)}</span> : null}
        </div>
      </header>
      {switching ? (
        <SwitchDialog
          bridge={bridge}
          project={project}
          member={member}
          onSaid={(words) => {
            setSessionNote(null);
            setSwitchSaid(words);
            onChanged();
          }}
          onClose={() => setSwitching(false)}
        />
      ) : null}
      {reading ? <HistoryDialog bridge={bridge} project={project} member={member} onClose={() => setReading(false)} /> : null}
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
          {canStart ? (
            <button type="button" className="primary-button" disabled={busy} onClick={() => void stopOrStart("memberStart")}>
              Start
            </button>
          ) : null}
        </div>
      )}
    </article>
  );
}
