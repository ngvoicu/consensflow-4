import { useState } from "react";
import type { MemberView } from "../bindings/MemberView";
import type { TerminalView } from "../bindings/TerminalView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { TerminalPane } from "../terminal/TerminalPane";
import { useStopStart } from "./hooks";
import { Icon, ICONS, IconButton, Lamp } from "./parts";
import { takesTasks } from "./projectForms";
import { HistoryDialog, SwitchDialog } from "./ProjectDialogs";
import { asTerminal, memberLine, memberNow, notRunningWords, runsNow, taskTerminals, terminalTitle, unsaid } from "./words";

/** A card in a terminal column: a member's one terminal, or one task's terminal of a taking member. */
export interface Card {
  /** Stable key: the member's name, or `<member> · <T-n>` for a task's terminal. */
  key: string;
  member: MemberView;
  terminal: TerminalView | null;
}

/**
 * The cards of these members, in their order: the Chief's and a lead's one terminal; for a
 * member that takes tasks, a card for each task's terminal, oldest task first, or one card for
 * the member while none of its tasks has a terminal.
 */
export function cardsOf(members: MemberView[]): Card[] {
  return members.flatMap((member): Card[] => {
    const terminals = takesTasks(member.role) ? taskTerminals(member) : [];
    if (terminals.length === 0) {
      return [{ key: member.name, member, terminal: null }];
    }
    return terminals.map((terminal) => ({ key: `${member.name} · ${terminal.task}`, member, terminal }));
  });
}

/** The card asked for: a task's terminal's by its task, or a member's first card. */
export function cardAsked(cards: Card[], member: string, task: string | null): string {
  const asked = cards.find((card) => card.member.name === member && card.terminal?.task === task && task !== null);
  return (asked ?? cards.find((card) => card.member.name === member))?.key ?? member;
}

/**
 * One terminal in its card: who it is (the member, and the task for a task's terminal), what it
 * reports, what holds it, and its actions (Own hands, Switch, New session, History, Stop, Hide).
 */
export function TerminalCard({
  bridge,
  project,
  paused = false,
  member: whole,
  terminal = null,
  inHand,
  since,
  hostId,
  bootId,
  isRemote,
  lit,
  leadIndex,
  collapsed = false,
  onToggleCollapse,
  onKeys,
  onHide,
  onChanged,
}: {
  bridge: Bridge;
  project: string;
  /** When true, the whole project is paused and no terminal offers an individual Start button. */
  paused?: boolean | undefined;
  member: MemberView;
  /** The task's terminal it shows, for a member that takes tasks; none for its one terminal. */
  terminal?: TerminalView | null;
  /** Whether it has somewhere to work: a coordinator always, a worker with a task in hand. */
  inHand: boolean;
  since: number;
  hostId?: string | undefined;
  bootId?: string | undefined;
  isRemote?: boolean | undefined;
  lit: boolean;
  /** Optional 0..2 index styling Lead cards to match Leadership settings. */
  leadIndex?: number | undefined;
  /** Horizontally collapses the card into a single title bar while keeping the PTY mounted. */
  collapsed?: boolean | undefined;
  onToggleCollapse?: (() => void) | undefined;
  /** The keyboard went into this card. */
  onKeys: () => void;
  onHide?: (() => void) | undefined;
  onChanged: () => void;
}) {
  const member = terminal ? asTerminal(whole, terminal) : whole;
  const task = terminal?.task ?? null;
  const isChief = member.role === "chief";
  const isCounsel = member.role === "counsel";
  const coordinates = member.role === "chief" || member.role === "lead";
  const standing = !takesTasks(member.role);
  const [handsProblem, setHandsProblem] = useState<string | null>(null);
  const [switching, setSwitching] = useState(false);
  const [switchSaid, setSwitchSaid] = useState<string | null>(null);
  const [confirmNewSession, setConfirmNewSession] = useState(false);
  const [sessionBusy, setSessionBusy] = useState(false);
  const [sessionNote, setSessionNote] = useState<string | null>(null);
  const [sessionProblem, setSessionProblem] = useState<string | null>(null);
  const [reading, setReading] = useState(false);
  const [notSent, setNotSent] = useState<string | null>(null);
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
          : "Started a fresh session; earlier conversation kept in History.",
      );
    }
    onChanged();
  };

  const now = memberNow(member, inHand);
  const [what, why] = notRunningWords(member, inHand, paused);
  const canStart = !paused && (standing ? member.stopped || member.held !== null : member.stopped || inHand);
  const title = isChief ? "Chief of Staff" : task !== null ? terminalTitle(member, task) : `@${member.name}`;
  const all = task !== null && taskTerminals(whole).length > 1;

  return (
    <article
      className="terminal-card"
      data-role={member.role}
      data-member={member.name}
      data-task={task ?? undefined}
      data-lead-index={leadIndex !== undefined ? String(leadIndex) : undefined}
      data-focused={lit ? "true" : undefined}
      data-collapsed={collapsed ? "true" : undefined}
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
          <span className="terminal-chip" data-tone="counsel" title="Your read-only advisor. Messages to Chief or leads wait for your approval.">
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
            <span className="terminal-chip" data-tone="unread" title="Messages it has not read">
              {member.unread} unread
            </span>
          ) : null}
          {coordinates ? (
            <button
              type="button"
              role="switch"
              aria-checked={member.ownHands}
              className="quiet-button hands-switch"
              title="On: it does the work itself. Off: it gives the work to workers, as tasks. It is told when you change it."
              onClick={() => void turnHands()}
            >
              {member.ownHands ? "Own hands: on" : "Own hands: off"}
            </button>
          ) : null}
          {standing ? (
            <button
              type="button"
              className="quiet-button"
              title={`Switch ${title} to another harness or model, on a new conversation handed what is open`}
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
                title={`Start a fresh session for ${title} on its current harness and model, keeping earlier conversations in History`}
                onClick={() => setConfirmNewSession(true)}
              >
                New session
              </button>
            )
          ) : null}
          <button
            type="button"
            className="quiet-button"
            title={`What you and ${title} said in each of its conversations, kept by the board, with what was written on the board`}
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
                  title="Its terminal is ended, with whatever it is doing now"
                  onClick={() => {
                    setStopping(false);
                    void stopOrStart("memberStop");
                  }}
                >
                  Yes, stop it
                </button>
                <button type="button" className="quiet-button" onClick={() => setStopping(false)}>
                  No
                </button>
              </>
            ) : (
              <button
                type="button"
                className="quiet-button"
                title={all ? `End each of @${member.name}'s terminals; none is started again until you start it` : "End its terminal; it is not started again until you start it"}
                onClick={() => setStopping(true)}
              >
                Stop
              </button>
            )
          ) : null}
          {!coordinates && onHide ? (
            all ? (
              <IconButton paths={ICONS.hide} tip="Hide its terminals" label={`Hide @${member.name}'s terminals`} onClick={onHide} />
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
          {notSent ? <span className="terminal-note" data-tone="bad">{notSent}</span> : null}
          {handsProblem ? <span className="terminal-note" data-tone="bad">{handsProblem}</span> : null}
          {sessionProblem ? <span className="terminal-note" data-tone="bad">{sessionProblem}</span> : null}
          {member.switchingTo ? (
            <span className="terminal-note">Switched to {member.switchingTo} once its turn ends</span>
          ) : switchSaid ? (
            <span className="terminal-note">{switchSaid}</span>
          ) : sessionNote ? (
            <span className="terminal-note">{sessionNote}</span>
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
            setSwitchSaid(words);
            onChanged();
          }}
          onClose={() => setSwitching(false)}
        />
      ) : null}
      {reading ? <HistoryDialog bridge={bridge} project={project} member={member} onClose={() => setReading(false)} /> : null}
      {member.paneId ? (
        <TerminalPane
          bridge={bridge}
          paneId={member.paneId}
          since={since}
          hostId={hostId}
          bootId={bootId}
          isRemote={isRemote}
          onNotSent={setNotSent}
        />
      ) : (
        <div className="terminal-off">
          <div className="terminal-off-what">{what}</div>
          <div className="terminal-off-why">{why}</div>
          {canStart ? (
            <button type="button" className="primary-button" disabled={busy} onClick={() => void stopOrStart("memberStart")}>
              Start it
            </button>
          ) : null}
        </div>
      )}
    </article>
  );
}
