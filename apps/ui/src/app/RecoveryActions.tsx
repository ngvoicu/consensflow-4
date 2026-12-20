import { useState } from "react";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { SwitchDialog } from "./dialogs/SwitchDialog";
import { outlivesTasks } from "./roles";
import { clockTime } from "./words";

export interface RecoveryHandlers {
  onChanged: () => void;
  onSaid?: ((words: string) => void) | undefined;
  onOpenTask?: ((task: TaskView) => void) | undefined;
  onTeamSettings?: ((member: string) => void) | undefined;
}

export interface RecoveryContext {
  board: BoardView;
  actions: RecoveryHandlers;
}

interface Props {
  member: MemberView;
  board: BoardView;
  bridge: Bridge;
  actions: RecoveryHandlers;
}

type Block = Extract<MemberView["availability"], { state: "blocked" }>;

/** A change of incident or version closes the old confirmation and discards its draft. */
export function RecoveryActions(props: Props) {
  const block = props.member.availability;
  const project = props.board.project;
  if (project.paused || project.archived || props.member.stopped || block.state !== "blocked" ||
      block.retrying || !block.actions?.length) return null;
  const { incident, version } = block.key;
  return <Controls key={`${project.slug}:${props.member.name}:${incident}:${version}`} {...props} block={block} />;
}

function Controls({ bridge, member, board, block, actions }: Props & { block: Block }) {
  const { name } = member;
  const { key, actions: allowed = [] } = block;
  const [dialog, show] = useState<"schedule" | "verify" | "switch" | null>(null);
  const [date, setDate] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const [sent, setSent] = useState("");
  const project = board.project.slug;
  const reset = member.limit?.providerResetMs;
  const at = new Date(date).getTime();
  const task = board.tasks.find((t) => t.id === block.task && t.assignee === name);
  const pending = busy || !!sent;
  const request = async (call: BoardCall, receipt: string) => {
    if (pending) return;
    setBusy(true);
    setProblem("");
    const result = await ask(bridge, project, call);
    setBusy(false);
    if (!result.ok) {
      setProblem(result.why);
    } else {
      show(null);
      setSent(receipt);
    }
    actions.onChanged();
  };
  const hasTryAgain = allowed.includes("tryAgain");
  const hasVerifyAccess = allowed.includes("verifyAccess");
  const switchClass = hasTryAgain || hasVerifyAccess ? "quiet-button" : "primary-button";
  return (
    <div className="recovery-actions" role="group" aria-label={`Recovery for @${name}`}>
      {hasTryAgain ? (
        <button type="button" className="primary-button" disabled={pending}
          onClick={() => void request({ call: "memberRetry", name, key }, "Retry requested")}>Try again</button>
      ) : null}
      {allowed.includes("scheduleRetry") ? (
        <button type="button" className="quiet-button" disabled={pending} aria-expanded={dialog === "schedule"}
          onClick={() => show(dialog === "schedule" ? null : "schedule")}>
          {block.retryAtMs === undefined ? "Schedule retry" : "Reschedule"}
        </button>
      ) : null}
      {allowed.includes("cancelRetry") ? (
        <button type="button" className="quiet-button" disabled={pending}
          onClick={() => void request({ call: "memberRetryCancel", name, key }, "Retry cancelled")}>Cancel retry</button>
      ) : null}
      {hasVerifyAccess ? (
        <button type="button" className="quiet-button" disabled={pending} aria-expanded={dialog === "verify"}
          onClick={() => show(dialog === "verify" ? null : "verify")}>Verify access</button>
      ) : null}
      {allowed.includes("switch") && (outlivesTasks(member.role) || actions.onTeamSettings) ? (
        <button type="button" className={switchClass} disabled={pending}
          onClick={() => outlivesTasks(member.role) ? show("switch") : actions.onTeamSettings?.(name)}>Switch harness</button>
      ) : null}
      {allowed.includes("reassign") && task && actions.onOpenTask ? (
        <button type="button" className="quiet-button" disabled={pending}
          onClick={() => actions.onOpenTask?.(task)}>Reassign {task.id}</button>
      ) : null}
      {dialog === "verify" && allowed.includes("verifyAccess") ? (
        <div className="recovery-detail">
          One short request may use quota. No task will resume.
          <button type="button" className="quiet-button" disabled={pending}
            onClick={() => void request({ call: "memberVerifyAccess", name, key }, "Access check requested")}>Send request</button>
          <button type="button" className="quiet-button" disabled={busy} onClick={() => show(null)}>Cancel</button>
        </div>
      ) : null}
      {dialog === "schedule" && allowed.includes("scheduleRetry") ? (
        <div className="recovery-detail">
          {reset !== undefined && reset > Date.now() ? (
            <button type="button" className="quiet-button" disabled={pending}
              onClick={() => void request({ call: "memberRetrySchedule", name, key }, "Retry scheduled")}>
              At provider reset · {clockTime(reset, Date.now()).text}
            </button>
          ) : null}
          <label>Local time
            <input type="datetime-local" value={date} onChange={(event) => setDate(event.target.value)} />
          </label>
          <button type="button" className="quiet-button" disabled={pending || !(at > Date.now())}
            onClick={() => void request({ call: "memberRetrySchedule", name, key, at_ms: at }, "Retry scheduled")}>Save time</button>
        </div>
      ) : null}
      {dialog === "switch" && allowed.includes("switch") ? (
        <SwitchDialog {...{ bridge, member, project }} onClose={() => show(null)} onDeferred={actions.onChanged}
          onSaid={(text) => { actions.onSaid?.(text); actions.onChanged(); }} />
      ) : null}
      {problem ? <span role="alert">{problem}</span> : null}
      {sent ? <span role="status">{sent}</span> : null}
    </div>
  );
}
