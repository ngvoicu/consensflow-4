import { useState } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { SeatView } from "../bindings/SeatView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { TerminalPane } from "../terminal/TerminalPane";
import { Button, Chip, Dot } from "./parts";
import { seatLine, seatNow, stoppedOrStartedBut } from "./words";

/** The Chief's terminal, and beside it the terminal of the member that is being looked at. */
export function Dock({
  bridge,
  board,
  since,
  shown,
  onShow,
  onChanged,
}: {
  bridge: Bridge;
  board: BoardView;
  since: number;
  shown: string | null;
  onShow: (seat: string) => void;
  onChanged: () => void;
}) {
  const project = board.project.slug;
  const chief = board.seats.find((seat) => seat.role === "chief");
  const members = board.seats.filter((seat) => seat.role !== "chief");
  const member = members.find((seat) => seat.name === shown) ?? members.find((seat) => seat.running) ?? members[0];
  return (
    <div className="flex min-h-0 min-w-0 flex-1 gap-2 p-2">
      {chief ? (
        <div className="flex min-w-0 flex-[1.4] flex-col">
          <SeatTerminal bridge={bridge} project={project} seat={chief} since={since} canType title="Chief of Staff" onChanged={onChanged} />
        </div>
      ) : null}
      {member ? (
        <div className="flex min-w-0 flex-1 flex-col">
          {members.length > 1 ? (
            <div className="mb-1 flex gap-1 overflow-x-auto">
              {members.map((seat) => (
                <button
                  key={seat.name}
                  type="button"
                  onClick={() => onShow(seat.name)}
                  className={`flex items-center gap-1.5 rounded-md border px-2 py-0.5 font-mono text-xs ${seat.name === member.name ? "border-brand-line bg-brand-deep text-brand" : "border-line text-muted hover:text-soft"}`}
                >
                  <Dot tone={seatNow(seat).tone} />
                  {seat.name}
                </button>
              ))}
            </div>
          ) : null}
          <SeatTerminal key={member.name} bridge={bridge} project={project} seat={member} since={since} canType={false} title={`@${member.name}`} onChanged={onChanged} />
        </div>
      ) : null}
      {!chief && !member ? <div className="m-auto text-sm text-muted">This project has no seats yet.</div> : null}
    </div>
  );
}

/** One seat's terminal with its heading: who it is, what it reports, what holds it. */
function SeatTerminal({
  bridge,
  project,
  seat,
  since,
  canType,
  title,
  onChanged,
}: {
  bridge: Bridge;
  project: string;
  seat: SeatView;
  since: number;
  canType: boolean;
  title: string;
  onChanged: () => void;
}) {
  // A member's terminal is looked at, not typed into, until the person opens it for typing:
  // to answer a question it shows, or to press a key where a line would not start.
  const [typing, setTyping] = useState(canType);
  const [notSent, setNotSent] = useState<string | null>(null);
  // Stopping ends the terminal and whatever it is doing: asked twice.
  const [stopping, setStopping] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const now = seatNow(seat);
  const stopOrStart = async (call: "seatStop" | "seatStart") => {
    setStopping(false);
    setProblem(null);
    const answer = await ask(bridge, project, { call, name: seat.name });
    // What came of it, when it is not simply done: a start that failed, a stop that could
    // not end everything.
    setProblem(answer.ok ? stoppedOrStartedBut(answer.reply) : answer.why);
    onChanged();
  };
  return (
    <section className={`flex min-h-0 flex-1 flex-col overflow-hidden rounded-lg border bg-canvas ${typing && !canType ? "border-warn/50" : "border-line"}`}>
      <header className="flex items-center gap-2 border-b border-line bg-raised px-3 py-2">
        <Dot tone={now.tone} pulse={seat.status?.state === "working"} />
        <span className="shrink-0 whitespace-nowrap font-semibold">{title}</span>
        <span className="min-w-0 truncate font-mono text-xs text-muted">{seatLine(seat)}</span>
        <span className="ml-auto flex shrink-0 items-center gap-1.5">
          {seat.unread > 0 ? <Chip tone="brand">{seat.unread} unread</Chip> : null}
          {canType ? (
            <Chip title="What you type here goes to this terminal">you type here</Chip>
          ) : (
            <Button kind={typing ? "danger" : "plain"} onClick={() => setTyping((was) => !was)} title="A member's terminal takes your keys only while this is on">
              {typing ? "typing: on" : "read only"}
            </Button>
          )}
          {seat.running ? (
            stopping ? (
              <>
                <Button kind="danger" onClick={() => void stopOrStart("seatStop")} title="Its terminal is ended, with whatever it is doing now">
                  Yes, stop it
                </Button>
                <Button onClick={() => setStopping(false)}>No</Button>
              </>
            ) : (
              <Button onClick={() => setStopping(true)} title="End its terminal; it is not started again until you start it">
                Stop
              </Button>
            )
          ) : null}
        </span>
      </header>
      <div className="flex items-center gap-2 border-b border-line px-3 py-1 font-mono text-xs text-muted">
        <span className="truncate" title={now.text}>
          {now.text}
        </span>
        {seat.held ? <span className="truncate text-warn">· held: {seat.held}</span> : null}
        {notSent ? <span className="truncate text-bad">· {notSent}</span> : null}
        {problem ? <span className="truncate text-bad">· {problem}</span> : null}
      </div>
      <div className="min-h-0 flex-1">
        {seat.paneId ? (
          <TerminalPane bridge={bridge} paneId={seat.paneId} since={since} readOnly={!typing} onNotSent={setNotSent} />
        ) : (
          <div className="flex h-full flex-col items-center justify-center gap-2 text-sm text-muted">
            <div>{seat.stopped ? "You stopped it." : "Its terminal is not running."}</div>
            <div className="text-xs">
              {seat.stopped ? "It is not started for a message until you start it." : "It is started when there is something for it to read."}
            </div>
            <Button kind="brand" onClick={() => void stopOrStart("seatStart")}>
              Start it
            </Button>
          </div>
        )}
      </div>
    </section>
  );
}
