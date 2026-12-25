import { useEffect, useId, useRef, useState } from "react";
import type { MemberView } from "../../bindings/MemberView";
import type { ProjectView } from "../../bindings/ProjectView";
import type { RoutineView } from "../../bindings/RoutineView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { accentOf, splitCounsels } from "../consensus";
import { Dialog } from "../parts";
import { projectSaid } from "../projectForms";
import { speaker } from "../RoundRecord";
import { changeRoutine, isOnDemand, nextRunWords, type RoutineCall, scheduleWords, useRoutines } from "../routines";
import { RoutineForm } from "./RoutineForm";
import { type ReportAsked, RoutineReport, RoutineRuns, RunLine } from "./RoutineRuns";
import "../../styles/routines.css";

/** What the dialog shows: the routines, or one thing of them. */
type View =
  | { at: "list" }
  | { at: "form"; routine: RoutineView | null }
  | { at: "runs"; id: number; name: string }
  | { at: "report"; report: ReportAsked; back: View };

const LIST: View = { at: "list" };

/** The project's routines may run by themselves, be run now, and be changed, or not; and why, for the person. */
function projectSays({ archived, closed, paused }: ProjectView): string | null {
  if (archived) return "This project is archived. Its routines wait and are only shown until the project is restored.";
  if (closed) return "This project is closed. Its routines wait until you resume it.";
  return paused ? "This project is paused. Its routines still run, and start only the Counsels they need." : null;
}

function RoutineItem({
  bridge,
  project,
  view,
  regular,
  highlighted,
  onTouched,
  onChanged,
  onRemoved,
  onEdit,
  onRuns,
  onReport,
}: {
  bridge: Bridge;
  project: ProjectView;
  view: RoutineView;
  regular: readonly MemberView[];
  /** Whether the dialog was opened for this routine: it is brought into view, and marked. */
  highlighted: boolean;
  /** The person acts on the routine here in the list. */
  onTouched: () => void;
  onChanged: (told: RoutineView) => void;
  onRemoved: () => void;
  onEdit: () => void;
  onRuns: () => void;
  onReport: (report: ReportAsked) => void;
}) {
  const { id, routine, problem, autoPaused, nextRunAtMs, running, lastRun } = view;
  const { name } = routine;
  const onDemand = isOnDemand(routine.schedule);
  const { archived, closed } = project;
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [refused, setRefused] = useState<string | null>(null);
  const confirmId = useId();
  const nameId = useId();
  const remove = useRef<HTMLButtonElement>(null);
  const card = useRef<HTMLLIElement>(null);

  useEffect(() => {
    if (highlighted) {
      card.current?.scrollIntoView?.({ block: "nearest" });
      card.current?.focus?.({ preventScroll: true });
    }
  }, [highlighted]);

  const change = async (call: RoutineCall) => {
    onTouched();
    setBusy(true);
    setRefused(null);
    const answer = await changeRoutine(bridge, project.slug, call);
    setBusy(false);
    if (typeof answer === "string") setRefused(answer);
    else onChanged(answer);
  };
  const removeIt = async () => {
    setBusy(true);
    setRefused(null);
    const answer = await ask(bridge, project.slug, { call: "routineRemove", id });
    setBusy(false);
    if (answer.ok) onRemoved();
    else setRefused(answer.why);
  };

  const whyNotNow = archived ? "The project is archived" : closed ? "The project is closed: resume it first" : running ? "It is running now" : null;
  return (
    <li
      className="routine"
      // On demand it is neither on nor off: it is ready to run.
      data-on={onDemand ? undefined : routine.enabled ? "true" : "false"}
      data-highlighted={highlighted ? "true" : undefined}
      aria-current={highlighted ? "true" : undefined}
      tabIndex={highlighted ? -1 : undefined}
      aria-labelledby={nameId}
      ref={card}
    >
      <div className="routine-head">
        <h3 id={nameId}>{name}</h3>
        {routine.members.map((member) => (
          <span key={member} className="routine-member" style={speaker(accentOf(member, regular))}>
            @{member}
          </span>
        ))}
        {routine.coordinated ? (
          <span className="routine-coordinated" title="The Consensus Coordinator brings the reports together as one">
            Coordinated
          </span>
        ) : null}
        {onDemand ? (
          <span className="routine-on-demand">On demand</span>
        ) : (
          <label className="routine-switch">
            <input
              type="checkbox"
              role="switch"
              aria-label={`Run ${name} on its schedule`}
              checked={routine.enabled}
              disabled={busy || archived}
              onChange={(event) => void change({ call: "routineSetEnabled", id, enabled: event.target.checked })}
            />
            <span aria-hidden="true">{routine.enabled ? "On" : "Off"}</span>
          </label>
        )}
      </div>
      <p className="routine-when">
        <span>{scheduleWords(routine.schedule)}</span>
        {onDemand ? (
          <span>Runs only when you press Run now</span>
        ) : !routine.enabled ? (
          <span>Off: runs only when you press Run now</span>
        ) : archived || closed ? (
          <span>Waits for the project</span>
        ) : nextRunAtMs !== undefined ? (
          <span>
            Next: <strong>{nextRunWords(nextRunAtMs, routine.schedule.timezone)}</strong>
          </span>
        ) : null}
      </p>
      {problem ? (
        <p className="routine-problem" data-off={autoPaused ? "true" : undefined}>
          <strong>{autoPaused ? "Turned off by ConsensFlow." : "Right now:"}</strong> {problem}
          {autoPaused ? " Fix this, then turn the routine back on." : ""}
        </p>
      ) : null}
      <div role="status">{lastRun ? <RunLine run={lastRun} label="Last run" onReport={onReport} /> : <p className="routine-run">Not run yet.</p>}</div>
      <div className="routine-tools">
        <button
          type="button"
          className="quiet-button"
          aria-label={`Run ${name} now`}
          title={whyNotNow ?? (onDemand ? "Ask its Counsels now" : "Ask its Counsels now, whether it is on or off")}
          disabled={busy || whyNotNow !== null}
          onClick={() => void change({ call: "routineRunNow", id })}
        >
          {running ? "Running…" : "Run now"}
        </button>
        <button type="button" className="quiet-button" aria-label={`History of ${name}`} onClick={onRuns}>
          History
        </button>
        {!archived ? (
          <>
            <button type="button" className="quiet-button" aria-label={`Edit ${name}`} disabled={busy} onClick={onEdit}>
              Edit
            </button>
            <button
              type="button"
              className="quiet-button"
              aria-label={`Delete ${name}`}
              aria-expanded={confirming}
              aria-controls={confirmId}
              disabled={busy}
              onClick={() => {
                onTouched();
                setConfirming(!confirming);
              }}
              ref={remove}
            >
              Delete
            </button>
          </>
        ) : null}
      </div>
      {confirming ? (
        <div className="routine-confirm" id={confirmId} role="group" aria-label={`Confirm deleting ${name}`}>
          <span>
            Delete {name} and its history?{running ? " The run under way is cancelled." : ""} This cannot be undone.
          </span>
          <button type="button" className="danger-button" disabled={busy} onClick={() => void removeIt()}>
            Yes, delete
          </button>
          <button
            type="button"
            className="quiet-button"
            disabled={busy}
            onClick={() => {
              setConfirming(false);
              remove.current?.focus();
            }}
          >
            Cancel
          </button>
        </div>
      ) : null}
      {refused ? (
        <p className="dialog-refusal" role="alert">
          {refused}
        </p>
      ) : null}
    </li>
  );
}

/**
 * A project's routines: what its Counsels are asked at set times or on demand, how each last went, and every run
 * and report behind it. From the Inbox, `initialRound` opens straight on the report of that round, and
 * `initialRoutineId` on the list with that routine marked until the person acts on one or leaves the list.
 */
export function RoutinesDialog({
  bridge,
  project,
  projects = [],
  members,
  change,
  canHostCapabilities,
  canOnDemand,
  initialRound,
  initialRoutineId,
  onClose,
}: {
  bridge: Bridge;
  project: ProjectView;
  /** Full project list so multi-thread projects read as "Project / Thread". */
  projects?: readonly ProjectView[] | undefined;
  members: readonly MemberView[];
  /** The board's change count: what is shown is read again as the host changes it. */
  change: number;
  /** Whether the host says what Browser Use and Computer Use are set to. */
  canHostCapabilities: boolean;
  /** Whether the host takes a routine without a schedule. */
  canOnDemand?: boolean | undefined;
  initialRound?: number | undefined;
  initialRoutineId?: number | undefined;
  onClose: () => void;
}) {
  const { coordinator, regular } = splitCounsels(members.filter((one) => one.role === "counsel"));
  const { routines, problem, refresh } = useRoutines(bridge, project.slug, change);
  const [view, setView] = useState<View>(() => (initialRound === undefined ? LIST : { at: "report", report: { round: initialRound }, back: LIST }));
  const [highlighted, setHighlighted] = useState(initialRoutineId);
  const heading = useRef<HTMLHeadingElement>(null);

  // Another view: the keyboard goes to its name, as what it was on is gone. A form takes it to its first field.
  const shownBefore = useRef(view);
  useEffect(() => {
    if (shownBefore.current !== view && view.at !== "form") heading.current?.focus();
    shownBefore.current = view;
  }, [view]);

  /** What is written in the form and not saved is asked about before the dialog closes. */
  const unsaved = useRef(false);
  const [leaving, setLeaving] = useState(false);
  const mayClose = () => {
    if (unsaved.current) setLeaving(true);
    return !unsaved.current;
  };
  const show = (next: View) => {
    unsaved.current = false;
    setLeaving(false);
    setHighlighted(undefined);
    setView(next);
  };

  const titles = { list: "Routines", form: view.at === "form" && view.routine ? "Edit routine" : "New routine", runs: "Routine history", report: "Routine report" };
  const back = view.at === "runs" ? LIST : view.at === "report" ? view.back : null;
  const history = view.at === "runs" ? view : back?.at === "runs" ? back : null;
  const says = projectSays(project);
  const projectLabel = projectSaid(projects, project);

  return (
    <Dialog kind="wide" labelledBy="routines-title" onClose={onClose} mayClose={mayClose}>
      <div className="routines">
        <header className="routines-head">
          <div className="dialog-header">
            <h2 id="routines-title" ref={heading} tabIndex={-1}>
              {titles[view.at]}
            </h2>
            <span className="routines-of">
              {view.at === "runs" ? `${view.name} · ` : view.at === "report" ? `Round ${view.report.round} · ` : ""}
              {projectLabel}
            </span>
          </div>
          <div className="routines-head-actions">
            {back ? (
              <button type="button" className="quiet-button" onClick={() => show(back)}>
                {back.at === "runs" ? "Back to history" : "All routines"}
              </button>
            ) : null}
            {view.at === "list" && !project.archived ? (
              <button type="button" className="primary-button" disabled={regular.length === 0} onClick={() => show({ at: "form", routine: null })}>
                New routine
              </button>
            ) : null}
            <button type="button" className="quiet-button" onClick={() => mayClose() && onClose()}>
              Close
            </button>
          </div>
        </header>
        {leaving ? (
          <div className="settings-leave" role="alert">
            <span>This routine has changes that are not saved.</span>
            <button type="button" className="quiet-button" autoFocus onClick={() => setLeaving(false)}>
              Keep editing
            </button>
            <button type="button" className="danger-button" onClick={onClose}>
              Discard and close
            </button>
          </div>
        ) : null}

        {view.at === "form" ? (
          <RoutineForm
            bridge={bridge}
            project={project}
            routine={view.routine}
            regular={regular}
            hasCoordinator={coordinator !== null}
            canHostCapabilities={canHostCapabilities}
            canOnDemand={canOnDemand}
            onUnsaved={(is) => {
              unsaved.current = is;
              if (!is) setLeaving(false);
            }}
            onSaved={(told) => {
              refresh(told);
              show(LIST);
            }}
            onCancel={() => show(LIST)}
          />
        ) : (
          <>
            {/* Under a report opened from it the history stays as it is: its older pages, and how far it is scrolled. */}
            {history ? (
              <div className="routines-body" hidden={view !== history}>
                <RoutineRuns bridge={bridge} project={project.slug} id={history.id} change={change} onReport={(report) => show({ at: "report", report, back: history })} />
              </div>
            ) : null}
            {view === history ? null : (
              <div className="routines-body">
                {view.at === "report" ? (
                  <RoutineReport key={view.report.round} bridge={bridge} project={project.slug} report={view.report} regular={regular} change={change} />
                ) : (
                  <>
                    <p className="dialog-help">
                      A routine asks your Counsels the same question at set times or on demand, with nobody at their terminals. What they report comes to your Inbox.
                    </p>
                    {says ? (
                      <p className="routines-note" role="note">
                        {says}
                      </p>
                    ) : null}
                    {problem ? (
                      <p className="dialog-refusal" role="alert">
                        Could not read this project's routines: {problem}
                      </p>
                    ) : null}
                    {routines === null ? (
                      problem ? null : <p className="routines-empty">Reading…</p>
                    ) : routines.length === 0 ? (
                      <p className="routines-empty">
                        {regular.length > 0 ? "No routines yet." : "A routine asks a Counsel, and this project has none. Add one in Project settings."}
                      </p>
                    ) : (
                      <ul className="routine-list" aria-label="Routines">
                        {routines.map((one) => (
                          <RoutineItem
                            key={one.id}
                            bridge={bridge}
                            project={project}
                            view={one}
                            regular={regular}
                            highlighted={one.id === highlighted}
                            onTouched={() => setHighlighted(undefined)}
                            onChanged={refresh}
                            onRemoved={() => {
                              refresh();
                              heading.current?.focus();
                            }}
                            onEdit={() => show({ at: "form", routine: one })}
                            onRuns={() => show({ at: "runs", id: one.id, name: one.routine.name })}
                            onReport={(report) => show({ at: "report", report, back: LIST })}
                          />
                        ))}
                      </ul>
                    )}
                  </>
                )}
              </div>
            )}
          </>
        )}
      </div>
    </Dialog>
  );
}
