import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { TerminalView } from "../bindings/TerminalView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { TerminalPane } from "../terminal/TerminalPane";
import { DockStrip } from "./dockStrip";
import { useStopStart } from "./hooks";
import { holdsTask } from "./lanes";
import { FoldButton, ICONS, IconButton, Lamp } from "./parts";
import { asTerminal, notRunningWords, runsNow, memberLine, memberNow, taskTerminals, terminalTitle, unsaid } from "./words";
import { takesTasks } from "./projectForms";
import { HistoryDialog, SwitchDialog } from "./ProjectDialogs";

/** Gives a card's terminal the keyboard, without the browser moving the row to it. */
function giveKeyboard(card: HTMLElement): void {
  card.querySelector<HTMLElement>(".xterm-helper-textarea")?.focus({ preventScroll: true });
}

/** A card in the dock: a member's one terminal, or one task's terminal of a member that takes tasks. */
export interface Card {
  /** What names the card: the member's name, or `w1 · T-2` for a task's terminal. */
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
 * The terminals: the Chief's card first, then each lead's (the person briefs them there), then
 * the terminals of each worker the person asked to see, in the order they asked: one for each
 * task it holds. A terminal shown opens at the right end of the row, comes into view and takes
 * the keyboard; nothing already there changes size or place.
 */
export function Dock({
  bridge,
  board,
  since,
  hostId,
  bootId,
  isRemote,
  shown,
  reveal,
  folded,
  onFold,
  onHide,
  onChanged,
}: {
  bridge: Bridge;
  board: BoardView;
  since: number;
  hostId?: string | undefined;
  bootId?: string | undefined;
  isRemote?: boolean | undefined;
  /** The workers whose terminals are shown, in the order they were asked for. */
  shown: string[];
  /**
   * The card to be brought into view, and a number that counts each asking: the member's, or
   * its task's terminal's when a task is named.
   */
  reveal: { member: string; task: string | null; n: number } | null;
  folded: boolean;
  onFold: () => void;
  onHide: (member: string) => void;
  onChanged: () => void;
}) {
  const project = board.project.slug;
  const chief = board.members.find((member) => member.role === "chief");
  const leads = board.members.filter((member) => member.role === "lead");
  const members = shown.map((name) => board.members.find((member) => member.name === name && takesTasks(member.role))).filter((member): member is MemberView => member !== undefined);
  const cards = cardsOf([...(chief ? [chief] : []), ...leads, ...members]);
  const stage = useRef<HTMLElement>(null);
  const map = useRef<HTMLElement>(null);
  const strip = useRef<DockStrip | null>(null);
  // The terminal lit is the one typed into: the one last shown, until the keyboard goes into
  // another's.
  const [lit, setLit] = useState<string | null>(chief?.name ?? leads[0]?.name ?? null);

  useEffect(() => {
    if (!stage.current) {
      return;
    }
    const made = new DockStrip(stage.current, map.current, giveKeyboard);
    strip.current = made;
    return () => {
      made.end();
      strip.current = null;
    };
  }, []);

  const names = cards.map((card) => card.key).join("\n");
  // A member's first card, or its task's terminal's.
  const cardOf = (member: string, task: string | null = null) =>
    stage.current?.querySelector<HTMLElement>(`:scope > .terminal-card[data-member="${CSS.escape(member)}"]${task === null ? "" : `[data-task="${CSS.escape(task)}"]`}`) ?? null;
  // The map follows the row: which cards are in it, in its order.
  useLayoutEffect(() => {
    strip.current?.update(
      cards.flatMap(({ member, terminal }) => {
        const card = cardOf(member.name, terminal?.task ?? null);
        if (!card) {
          return [];
        }
        if (terminal?.task) {
          return [{ card, name: terminalTitle(member, terminal.task), label: `${member.name} · ${terminal.task}` }];
        }
        return [{ card, name: member.role === "chief" ? "the Chief of Staff" : `@${member.name}`, label: member.role === "chief" ? "Chief" : member.name }];
      }),
    );
    // The cards are named by `names`; the rest is read from the page.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [names]);
  // And what each card says: its lamp, and which is lit (`ARCH-27`: explicit deps, no every-render redraw).
  useEffect(() => {
    strip.current?.redraw();
  }, [names, lit, board.change]);
  // A terminal the person asked to see is brought into view, and takes the keyboard.
  useEffect(() => {
    if (!reveal) {
      return;
    }
    const { member, task } = reveal;
    setLit(cardAsked(cards, member, task));
    // In the frame after: its terminal is in the page by then, and has the field the
    // keyboard goes into.
    const frame = requestAnimationFrame(() => {
      const card = (task !== null ? cardOf(member, task) : null) ?? cardOf(member);
      if (card) {
        strip.current?.go(card);
      }
    });
    return () => cancelAnimationFrame(frame);
    // Once for each asking, which `n` counts.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reveal?.n]);

  return (
    <aside className="dock" aria-label="Terminal dock">
      <div className="panel-head dock-head">
        <nav className="dock-map" ref={map} aria-label="Terminals in the dock" />
        <h2 className="dock-title">Terminals</h2>
        <FoldButton pressed={!folded} what="terminals" to="right" onClick={onFold} />
      </div>
      <section className="stage" ref={stage} aria-label="Terminals">
        {cards.map(({ key, member, terminal }) => (
          <TerminalCard
            key={key}
            bridge={bridge}
            project={project}
            member={member}
            terminal={terminal}
            inHand={!takesTasks(member.role) || terminal !== null || holdsTask(board, member)}
            since={since}
            hostId={hostId}
            bootId={bootId}
            isRemote={isRemote}
            lit={lit === key}
            onKeys={() => setLit(key)}
            onHide={() => onHide(member.name)}
            onChanged={onChanged}
          />
        ))}
        {cards.length === 0 ? <p className="stage-empty">This project has nobody to brief yet: no Chief and no lead. Add one in Project settings.</p> : null}
      </section>
    </aside>
  );
}

/**
 * One terminal in its card: who it is (the member, and the task for a task's terminal), what it
 * reports, what holds it, and its buttons.
 */
export function TerminalCard({
  bridge,
  project,
  member: whole,
  terminal = null,
  inHand,
  since,
  hostId,
  bootId,
  isRemote,
  lit,
  onKeys,
  onHide,
  onChanged,
}: {
  bridge: Bridge;
  project: string;
  member: MemberView;
  /** The task's terminal it shows, for a member that takes tasks; none for its one terminal. */
  terminal?: TerminalView | null;
  /** Whether it has somewhere to work: the Chief always, a worker with a task in hand. */
  inHand: boolean;
  since: number;
  hostId?: string | undefined;
  bootId?: string | undefined;
  isRemote?: boolean | undefined;
  lit: boolean;
  /** The keyboard went into this card. */
  onKeys: () => void;
  onHide: () => void;
  onChanged: () => void;
}) {
  // A task's terminal is shown by what it reports, not by the member's first terminal.
  const member = terminal ? asTerminal(whole, terminal) : whole;
  const task = terminal?.task ?? null;
  const isChief = member.role === "chief";
  const coordinates = !takesTasks(member.role);
  const [handsProblem, setHandsProblem] = useState<string | null>(null);
  // Switch: the Chief or a lead, to another harness or model.
  const [switching, setSwitching] = useState(false);
  const [switchSaid, setSwitchSaid] = useState<string | null>(null);
  // Its history: what you and it said, kept by the board.
  const [reading, setReading] = useState(false);
  // Its own hands, turned by the person: it is told, once.
  const turnHands = async () => {
    setHandsProblem(null);
    const answer = await ask(bridge, project, { call: "memberHands", name: member.name, own_hands: !member.ownHands });
    if (answer.ok) {
      onChanged();
    } else {
      setHandsProblem(answer.why);
    }
  };
  // A worker's terminal is looked at, not typed into, until the person opens it for typing:
  // to answer a question it shows, or to press a key where a line would not start. The
  // board's own messages do not come through here: the host writes them into the terminal.
  // The Chief's and a lead's take the person's keys from the start: the person talks to them.
  const talkedTo = !takesTasks(member.role);
  const [typing, setTyping] = useState(talkedTo);
  const [notSent, setNotSent] = useState<string | null>(null);
  // Stopping ends the terminal and whatever it is doing: asked twice.
  const [stopping, setStopping] = useState(false);
  const { problem, busy, stopOrStart } = useStopStart(bridge, project, member.name, onChanged);
  const now = memberNow(member, inHand);
  const [what, why] = notRunningWords(member, inHand);
  const title = isChief ? "Chief of Staff" : task !== null ? terminalTitle(member, task) : `@${member.name}`;
  // Hidden or stopped, a member that takes tasks goes with all its tasks' terminals.
  const all = task !== null && taskTerminals(whole).length > 1;
  return (
    <article
      className="terminal-card"
      data-role={member.role}
      data-member={member.name}
      data-task={task ?? undefined}
      data-focused={lit ? "true" : undefined}
      data-typing={!talkedTo && typing ? "open" : undefined}
      aria-label={`${title}'s terminal`}
      onFocusCapture={onKeys}
    >
      <header className="terminal-head">
        <Lamp state={now.lamp} />
        <span className="terminal-name">{title}</span>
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
          {coordinates ? (
            <button type="button" className="quiet-button" title={`Switch ${title} to another harness or model, on a new conversation handed what is open`} onClick={() => setSwitching(true)}>
              Switch
            </button>
          ) : null}
          {coordinates ? (
            <button type="button" className="quiet-button" title={`What you and ${title} said in each of its conversations, kept by the board, with what was written on the board`} onClick={() => setReading(true)}>
              History
            </button>
          ) : null}
          {talkedTo ? null : (
            <button
              type="button"
              role="switch"
              aria-checked={typing}
              className="quiet-button typing-switch"
              title="A worker's terminal takes your keys only while this is on. The board's messages reach it either way."
              onClick={() => setTyping((was) => !was)}
            >
              {typing ? "Typing: on" : "Read only"}
            </button>
          )}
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
          {coordinates ? null : all ? (
            <IconButton paths={ICONS.hide} tip="Hide its terminals" label={`Hide @${member.name}'s terminals`} onClick={onHide} />
          ) : (
            <IconButton paths={ICONS.hide} tip="Hide terminal" label={`Hide ${title}'s terminal`} onClick={onHide} />
          )}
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
          {member.switchingTo ? <span className="terminal-note">Switched to {member.switchingTo} once its turn ends</span> : switchSaid ? <span className="terminal-note">{switchSaid}</span> : null}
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
          readOnly={!typing}
          onNotSent={setNotSent}
        />
      ) : (
        <div className="terminal-off">
          <div className="terminal-off-what">{what}</div>
          <div className="terminal-off-why">{why}</div>
          {member.stopped || inHand ? (
            <button type="button" className="primary-button" disabled={busy} onClick={() => void stopOrStart("memberStart")}>
              Start it
            </button>
          ) : null}
        </div>
      )}
    </article>
  );
}
