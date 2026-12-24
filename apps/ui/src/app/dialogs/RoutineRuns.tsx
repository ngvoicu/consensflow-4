import { useEffect, useState } from "react";
import type { ConsensusRoundView } from "../../bindings/ConsensusRoundView";
import type { MemberView } from "../../bindings/MemberView";
import type { RoutineRunView } from "../../bindings/RoutineRunView";
import type { Bridge } from "../../host/bridge";
import { formatLocalTime } from "../boardMessages";
import { isOver } from "../consensus";
import { listed } from "../projectForms";
import { readRound, RoundRecord } from "../RoundRecord";
import { RUN_WORDS, runWords, useRoutineRuns } from "../routines";

/** A report to be shown: its round, and the run it is of where that is known. */
export interface ReportAsked {
  round: number;
  run?: RoutineRunView;
}

/** One run in a line: when, how it went and why, and its report where it asked anybody. */
export function RunLine({ run, label, onReport }: { run: RoutineRunView; label?: string; onReport?: (report: ReportAsked) => void }) {
  const { round, slotAtMs, startedAtMs, state } = run;
  const at = formatLocalTime(slotAtMs ?? startedAtMs);
  const words = runWords(run);
  return (
    <div className="routine-run" data-state={state}>
      {label ? <span>{label}</span> : null}
      <time dateTime={new Date(slotAtMs ?? startedAtMs).toISOString()}>{at}</time>
      <span className="routine-run-state">{RUN_WORDS[state]}</span>
      {slotAtMs === undefined ? <span>started by hand</span> : null}
      {words ? <span className="routine-run-words">{words}</span> : null}
      {round !== undefined && onReport ? (
        <button type="button" className="quiet-button" aria-label={`Open report of ${at}, round ${round}`} onClick={() => onReport({ round, run })}>
          Open report
        </button>
      ) : null}
    </div>
  );
}

/** Every run of one routine, the last first, a page at a time. */
export function RoutineRuns({
  bridge,
  project,
  id,
  change,
  onReport,
}: {
  bridge: Bridge;
  project: string;
  id: number;
  change: number;
  onReport: (report: ReportAsked) => void;
}) {
  const { found, problem, loadingOlder, loadOlder } = useRoutineRuns(bridge, project, id, change);
  return (
    <>
      {problem ? (
        <p className="dialog-refusal" role="alert">
          Could not read its history: {problem}
        </p>
      ) : null}
      {!found ? (
        problem ? null : <p className="routines-empty">Reading…</p>
      ) : found.runs.length === 0 ? (
        <p className="routines-empty">Not run yet.</p>
      ) : (
        <ol className="routine-runs" aria-label="Runs">
          {found.runs.map((run) => (
            <li key={run.id}>
              <RunLine run={run} onReport={onReport} />
            </li>
          ))}
        </ol>
      )}
      {found?.hasMore ? (
        <button type="button" className="quiet-button routine-older" aria-disabled={loadingOlder} onClick={() => void loadOlder()}>
          {loadingOlder ? "Loading…" : "Load older"}
        </button>
      ) : null}
    </>
  );
}

/** What came of one run: its round whole, read again on the board's news until it is over. */
export function RoutineReport({
  bridge,
  project,
  report,
  regular,
  change,
}: {
  bridge: Bridge;
  project: string;
  report: ReportAsked;
  regular: readonly MemberView[];
  change: number;
}) {
  const [round, setRound] = useState<ConsensusRoundView | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const over = round !== null && isOver(round);
  // As it stood when it was opened: a run still going then is told by its round instead.
  const ended = report.run && report.run.state !== "running" ? report.run : null;
  const silent = (round?.participants ?? [])
    .filter((one) => one.status === "skipped" && one.answeredVersion === undefined)
    .map((one) => `@${one.member}`);
  useEffect(() => {
    if (over) return;
    let latest = true;
    void readRound(bridge, project, report.round).then((read) => {
      if (!latest) return;
      const failed = typeof read === "string";
      setProblem(failed ? read : null);
      if (!failed) setRound(read);
    });
    return () => {
      latest = false;
    };
  }, [bridge, project, report.round, change, over]);
  return (
    <>
      {ended ? (
        <RunLine run={ended} />
      ) : silent.length > 0 ? (
        <p className="routine-run">
          <span className="routine-run-words">No reply from {listed(silent)}.</span>
        </p>
      ) : null}
      {problem ? (
        <p className="dialog-refusal" role="alert">
          Could not load round {report.round}: {problem}
        </p>
      ) : null}
      {round ? (
        <>
          {over ? null : (
            <p className="dialog-note" role="status" data-tone="pending">
              Still running. Replies show here as they come in.
            </p>
          )}
          {/* Where nobody brought the reports together, they are what was asked for. */}
          <RoundRecord round={round} regular={regular} unfolded={!round.synthesis} />
        </>
      ) : problem ? null : (
        <p className="routines-empty">Reading…</p>
      )}
    </>
  );
}
