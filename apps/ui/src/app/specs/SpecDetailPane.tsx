// Read-first detail pane for one host-stored Native Spec (`[NS-03]`):
// Objective & Markdown with offline Mermaid diagrams, explicit acceptance criteria & recheck flags,
// milestones & derived blockers, linked Board tasks/assignees, linked CF4 Memory evidence,
// Quick Pause/Resume toggle, and portable export controls.

import { useId, type RefObject } from "react";
import type { NativeSpecView } from "../../bindings/NativeSpecView";
import type { ProjectView } from "../../bindings/ProjectView";
import { SafeMarkdown } from "../markdown";
import { Problem } from "../parts";
import { originThreadLabel } from "../projectForms";
import { MEMORY_BASIS_LABELS, MEMORY_LIMITATION_LABELS, MemoryChips } from "../projectMemory";
import { SpecDiagram } from "../specDiagrams";
import {
  deriveSpecBlockers,
  formatShortDate,
  milestoneStatusLabel,
  priorityLabel,
  progressPercent,
  statusLabel,
  taskOutcomeLabel,
  taskStateLabel,
} from "./specHelpers";

export interface ExportFeedback {
  tone: "ok" | "info" | "error";
  message: string;
  warnings: readonly string[];
}

export function SpecDetailPane({
  paneRef,
  projectSlug,
  projects,
  selectedSlug,
  spec: rawSpec,
  loading,
  problem,
  archived,
  togglingStatus,
  busyCriterionSeq,
  exporting,
  actionProblem,
  exportFeedback,
  onDismissExportFeedback,
  onTogglePause,
  onCriterionAccept,
  onExportSpec,
}: {
  paneRef: RefObject<HTMLElement | null>;
  projectSlug: string;
  projects: readonly ProjectView[];
  selectedSlug?: string | null | undefined;
  spec: NativeSpecView | null;
  loading: boolean;
  problem: string | null;
  archived: boolean;
  togglingStatus: boolean;
  busyCriterionSeq: number | null;
  exporting: boolean;
  actionProblem: string | null;
  exportFeedback: ExportFeedback | null;
  onDismissExportFeedback: () => void;
  onTogglePause: (spec: NativeSpecView) => void;
  onCriterionAccept: (spec: NativeSpecView, seq: number, accepted: boolean) => void;
  onExportSpec: (slug: string) => void;
}) {
  const archivedNoteId = useId();
  const spec =
    rawSpec !== null && (selectedSlug === undefined || selectedSlug === null || rawSpec.slug === selectedSlug)
      ? rawSpec
      : null;

  if (loading && !spec) {
    return (
      <section ref={paneRef} className="ns-detail" aria-label="Spec details">
        <p className="specs-note" role="status">
          {selectedSlug ? `Loading spec ${selectedSlug}…` : "Loading spec…"}
        </p>
      </section>
    );
  }

  if (problem && !spec) {
    return (
      <section ref={paneRef} className="ns-detail" aria-label="Spec details">
        <Problem>{problem}</Problem>
      </section>
    );
  }

  if (!spec) {
    return (
      <section ref={paneRef} className="ns-detail" aria-label="Spec details">
        <p className="specs-note">Choose a spec on the left to inspect its requirements, criteria, and live progress.</p>
      </section>
    );
  }

  const canTogglePause = spec.status === "active" || spec.status === "paused";
  const isPaused = spec.status === "paused";
  const pauseLabel = togglingStatus ? (isPaused ? "Resuming…" : "Pausing…") : isPaused ? "Resume" : "Pause";
  const criteriaPct = progressPercent(spec.progress.criteriaAccepted, spec.progress.criteriaTotal);
  const tasksPct = progressPercent(spec.progress.tasksFinished, spec.progress.tasksTotal);
  const sortedCriteria = [...spec.criteria].sort((a, b) => a.seq - b.seq);
  const blockers = deriveSpecBlockers(spec);
  let mermaidIndex = 0;

  return (
    <section ref={paneRef} className="ns-detail" aria-label={`Spec details: ${spec.title}`}>
      <div className="ns-detail-inner">
        <header className="ns-detail-header">
          <div className="ns-detail-heading">
            <h3 className="ns-detail-title">{spec.title}</h3>
            <div className="ns-detail-meta">
              <span className="ns-slug-chip">{spec.slug}</span>
              <span className="status-chip" data-status={spec.status}>
                {statusLabel(spec.status)}
              </span>
              <span className="ns-priority" data-priority={spec.priority}>
                {priorityLabel(spec.priority)} priority
              </span>
              {spec.blindProjected ? <span className="ns-neutral-chip">Neutral view</span> : null}
              <span className="ns-updated">Updated {formatShortDate(spec.updatedAtMs)}</span>
            </div>
          </div>
          <div className="ns-detail-actions">
            {canTogglePause ? (
              <button
                type="button"
                className={isPaused ? "primary-button ns-pause-btn" : "quiet-button ns-pause-btn"}
                disabled={archived || togglingStatus}
                aria-busy={togglingStatus || undefined}
                aria-describedby={archived ? archivedNoteId : undefined}
                title={
                  archived
                    ? "Restore this thread before changing spec status."
                    : isPaused
                      ? "Resume this spec so eligible linked tasks can start."
                      : "Pause this spec to hold new and queued linked tasks, in every thread that shares it."
                }
                onClick={() => onTogglePause(spec)}
              >
                {pauseLabel}
              </button>
            ) : null}
            <button
              type="button"
              className="quiet-button ns-export-btn"
              disabled={exporting}
              aria-busy={exporting || undefined}
              onClick={() => onExportSpec(spec.slug)}
            >
              {exporting ? "Exporting…" : "Export spec"}
            </button>
          </div>
        </header>

        {archived ? (
          <p id={archivedNoteId} className="ns-archived-banner" role="note">
            This thread is archived. Specs are read-only until the thread is restored.
          </p>
        ) : null}

        {problem ? <Problem>{problem}</Problem> : null}
        {actionProblem ? <Problem>{actionProblem}</Problem> : null}

        {exportFeedback ? (
          <div
            className="ns-export-feedback"
            data-tone={exportFeedback.tone}
            role={exportFeedback.tone === "error" ? "alert" : "status"}
          >
            <div className="ns-export-feedback-row">
              <span>{exportFeedback.message}</span>
              <button
                type="button"
                className="ns-feedback-dismiss"
                aria-label="Dismiss export notice"
                onClick={onDismissExportFeedback}
              >
                ×
              </button>
            </div>
            {exportFeedback.warnings.length > 0 ? (
              <div className="ns-export-warnings">
                <p className="ns-export-warnings-title">
                  Export {exportFeedback.warnings.length === 1 ? "warning" : "warnings"} ({exportFeedback.warnings.length}):
                </p>
                <ul>
                  {exportFeedback.warnings.map((warning, idx) => (
                    <li key={idx}>{warning}</li>
                  ))}
                </ul>
              </div>
            ) : null}
          </div>
        ) : null}

        <div className="ns-progress-strip" aria-label="Derived progress summary">
          <div className="ns-metric">
            <div className="ns-metric-head">
              <span className="ns-metric-label">Criteria</span>
              <span className="ns-metric-value">
                {spec.progress.criteriaAccepted}/{spec.progress.criteriaTotal} accepted
              </span>
              {spec.progress.criteriaRecheck > 0 ? (
                <span className="ns-recheck-pill">Needs recheck · {spec.progress.criteriaRecheck}</span>
              ) : null}
            </div>
            <div
              className="ns-progress-track"
              role="progressbar"
              aria-label={`Acceptance criteria: ${spec.progress.criteriaAccepted} of ${spec.progress.criteriaTotal} accepted`}
              aria-valuemin={0}
              aria-valuemax={Math.max(1, spec.progress.criteriaTotal)}
              aria-valuenow={Math.min(spec.progress.criteriaAccepted, spec.progress.criteriaTotal)}
            >
              <span className="ns-progress-fill" data-tone="ok" style={{ width: `${criteriaPct}%` }} />
            </div>
          </div>

          <div className="ns-metric">
            <div className="ns-metric-head">
              <span className="ns-metric-label">Linked tasks</span>
              <span className="ns-metric-value">
                {spec.progress.tasksFinished}/{spec.progress.tasksTotal} finished
                {spec.progress.tasksActive > 0 ? ` · ${spec.progress.tasksActive} active` : ""}
                {spec.progress.tasksCancelled > 0 ? ` · ${spec.progress.tasksCancelled} cancelled` : ""}
              </span>
            </div>
            <div
              className="ns-progress-track"
              role="progressbar"
              aria-label={`Linked tasks: ${spec.progress.tasksFinished} of ${spec.progress.tasksTotal} finished`}
              aria-valuemin={0}
              aria-valuemax={Math.max(1, spec.progress.tasksTotal)}
              aria-valuenow={Math.min(spec.progress.tasksFinished, spec.progress.tasksTotal)}
            >
              <span className="ns-progress-fill" style={{ width: `${tasksPct}%` }} />
            </div>
          </div>
        </div>

        {/* 1. Objective & Details (Markdown + Offline Mermaid) */}
        <section className="ns-section" aria-labelledby="ns-sec-objective">
          <h4 id="ns-sec-objective" className="ns-section-title">
            Objective &amp; details
          </h4>
          {spec.objective.trim().length > 0 ? (
            <div className="ns-objective">
              <SafeMarkdown text={spec.objective} headingLevels="subordinate" />
            </div>
          ) : null}
          {spec.bodyMd.trim().length > 0 ? (
            <article key={spec.slug} className="spec-markdown ns-body-md">
              <SafeMarkdown
                text={spec.bodyMd}
                headingLevels="document"
                renderFence={(lang, code) =>
                  lang.toLowerCase() === "mermaid" ? <SpecDiagram code={code} index={mermaidIndex++} /> : null
                }
              />
            </article>
          ) : spec.objective.trim().length === 0 ? (
            <p className="ns-empty-line">No details written for this spec yet.</p>
          ) : null}
        </section>

        {/* 2. Acceptance Criteria */}
        <section className="ns-section" aria-labelledby="ns-sec-criteria">
          <div className="ns-section-head">
            <h4 id="ns-sec-criteria" className="ns-section-title">
              Acceptance criteria
            </h4>
            <span className="ns-section-count">
              {spec.progress.criteriaAccepted}/{spec.progress.criteriaTotal}
            </span>
          </div>
          {sortedCriteria.length === 0 ? (
            <p className="ns-empty-line">No acceptance criteria recorded yet.</p>
          ) : (
            <ol className="ns-criteria-list">
              {sortedCriteria.map((criterion) => {
                const saving = busyCriterionSeq === criterion.seq;
                const recheck = Boolean(criterion.needsRecheck);
                return (
                  <li
                    key={criterion.seq}
                    className="ns-criterion"
                    data-seq={criterion.seq}
                    data-accepted={criterion.accepted ? "true" : "false"}
                    data-recheck={recheck ? "true" : undefined}
                  >
                    <span className="ns-criterion-seq">#{criterion.seq}</span>
                    <div className="ns-criterion-body">
                      <p className="ns-criterion-text">{criterion.text}</p>
                      <div className="ns-criterion-meta">
                        <span className="ns-state-pill" data-state={criterion.accepted ? "accepted" : "pending"}>
                          {criterion.accepted ? "Accepted" : "Pending"}
                        </span>
                        {criterion.accepted && criterion.acceptedBy ? (
                          <span className="ns-provenance">
                            by {criterion.acceptedBy}
                            {criterion.acceptedAtMs ? ` · ${formatShortDate(criterion.acceptedAtMs)}` : ""}
                          </span>
                        ) : null}
                        {recheck ? <span className="ns-recheck-pill">Needs recheck</span> : null}
                      </div>
                    </div>
                    <div className="ns-criterion-actions">
                      {criterion.accepted && recheck ? (
                        <>
                          <button
                            type="button"
                            className="primary-button ns-criterion-btn"
                            aria-label={`Re-accept criterion ${criterion.seq}`}
                            aria-describedby={archived ? archivedNoteId : undefined}
                            disabled={archived || busyCriterionSeq !== null}
                            onClick={() => onCriterionAccept(spec, criterion.seq, true)}
                          >
                            {saving ? "Saving…" : "Re-accept"}
                          </button>
                          <button
                            type="button"
                            className="quiet-button ns-criterion-btn"
                            aria-label={`Unaccept criterion ${criterion.seq}`}
                            aria-describedby={archived ? archivedNoteId : undefined}
                            disabled={archived || busyCriterionSeq !== null}
                            onClick={() => onCriterionAccept(spec, criterion.seq, false)}
                          >
                            Unaccept
                          </button>
                        </>
                      ) : (
                        <button
                          type="button"
                          className={criterion.accepted ? "quiet-button ns-criterion-btn" : "primary-button ns-criterion-btn"}
                          aria-label={`${criterion.accepted ? "Unaccept" : "Accept"} criterion ${criterion.seq}`}
                          aria-describedby={archived ? archivedNoteId : undefined}
                          disabled={archived || busyCriterionSeq !== null}
                          onClick={() => onCriterionAccept(spec, criterion.seq, !criterion.accepted)}
                        >
                          {saving ? "Saving…" : criterion.accepted ? "Unaccept" : "Accept"}
                        </button>
                      )}
                    </div>
                  </li>
                );
              })}
            </ol>
          )}
        </section>

        {/* 3. Milestones & Blockers */}
        <section className="ns-section" aria-labelledby="ns-sec-milestones-blockers">
          <h4 id="ns-sec-milestones-blockers" className="ns-section-title">
            Milestones &amp; blockers
          </h4>

          <div className="ns-subsection">
            <div className="ns-subsection-head">
              <h5 className="ns-subsection-title">Blockers</h5>
              <span className="ns-section-count">{blockers.length}</span>
            </div>
            {blockers.length === 0 ? (
              <p className="ns-empty-line">No active blockers.</p>
            ) : (
              <ul className="ns-blockers-list" aria-label="Spec blockers">
                {blockers.map((blocker) => (
                  <li key={blocker.key} className="ns-blocker" data-kind={blocker.kind}>
                    <span className="ns-blocker-badge" data-kind={blocker.kind}>
                      {blocker.badge}
                    </span>
                    <span className="ns-mono-ref">{blocker.ref}</span>
                    <span className="ns-blocker-summary">{blocker.summary}</span>
                    {blocker.meta ? <span className="ns-blocker-meta">{blocker.meta}</span> : null}
                  </li>
                ))}
              </ul>
            )}
          </div>

          <div className="ns-subsection">
            <div className="ns-subsection-head">
              <h5 className="ns-subsection-title">Milestones</h5>
              <span className="ns-section-count">{spec.milestones.length}</span>
            </div>
            {spec.milestones.length === 0 ? (
              <p className="ns-empty-line">No milestones defined yet.</p>
            ) : (
              <ol className="ns-milestones-list" aria-label="Spec milestones">
                {spec.milestones.map((milestone) => (
                  <li key={milestone.id} className="ns-milestone">
                    <div className="ns-milestone-head">
                      <span className="ns-mono-ref">{milestone.id}</span>
                      <strong className="ns-milestone-title">{milestone.title}</strong>
                      <span className="ns-milestone-status" data-status={milestone.status.toLowerCase()}>
                        {milestoneStatusLabel(milestone.status)}
                      </span>
                    </div>
                    {milestone.summary ? <p className="ns-milestone-summary">{milestone.summary}</p> : null}
                  </li>
                ))}
              </ol>
            )}
          </div>
        </section>

        {/* 4. Linked Tasks & Assignees (derived from Board) */}
        <section className="ns-section" aria-labelledby="ns-sec-tasks">
          <div className="ns-section-head">
            <h4 id="ns-sec-tasks" className="ns-section-title">
              Linked tasks
            </h4>
            <span className="ns-section-count">{spec.linkedTasks.length}</span>
            {spec.tasksElsewhere ? (
              <span className="ns-section-count" title="Unfinished linked tasks in the other threads that share this spec">
                +{spec.tasksElsewhere} in other threads
              </span>
            ) : null}
          </div>
          {spec.linkedTasks.length === 0 ? (
            <p className="ns-empty-line">No Board tasks {spec.tasksElsewhere ? "of this thread " : ""}linked to this spec yet.</p>
          ) : (
            <ul className="ns-tasks-list" aria-label="Linked Board tasks">
              {spec.linkedTasks.map((task) => (
                <li
                  key={task.id}
                  className="ns-task-row"
                  data-task-id={task.id}
                  data-held={task.blockedByPausedSpec ? "true" : undefined}
                >
                  <span className="ns-mono-ref">{task.id}</span>
                  <span className="ns-task-title">{task.title}</span>
                  <div className="ns-task-tags">
                    <span className="ns-task-state" data-state={task.state}>
                      {taskStateLabel(task.state)}
                    </span>
                    <span className="ns-task-assignee">{task.assignee ? `@${task.assignee}` : "Unassigned"}</span>
                    {task.outcome ? (
                      <span className="ns-task-outcome" data-outcome={task.outcome}>
                        {taskOutcomeLabel(task.outcome)}
                      </span>
                    ) : null}
                    {task.blockedByPausedSpec ? (
                      <span className="ns-held-pill">Held by paused spec</span>
                    ) : null}
                  </div>
                </li>
              ))}
            </ul>
          )}
        </section>

        {/* 5. Linked CF4 Memory */}
        <section className="ns-section" aria-labelledby="ns-sec-memory">
          <div className="ns-section-head">
            <h4 id="ns-sec-memory" className="ns-section-title">
              Memory
            </h4>
            <span className="ns-section-count">{spec.linkedMemory.length}</span>
          </div>
          {spec.linkedMemory.length === 0 ? (
            <p className="ns-empty-line">No memory from linked tasks, and no CF4 Memory linked yet.</p>
          ) : (
            <ul className="ns-memory-list" aria-label="Linked CF4 Memory entries">
              {spec.linkedMemory.map((entry) => (
                <li key={entry.handle} className="ns-memory-row" data-handle={entry.handle}>
                  <div className="ns-memory-head">
                    <span className="ns-mono-ref">{entry.handle}</span>
                    <MemoryChips entry={entry} />
                    {entry.explicitLink ? (
                      <span className="memory-chip" data-provenance="linked" title="Linked to this spec by hand">
                        Linked
                      </span>
                    ) : null}
                    {entry.viaTaskId ? (
                      <span
                        className="memory-chip"
                        data-provenance="task"
                        title={`Memory entry from linked task ${entry.viaTaskId}`}
                      >
                        via {entry.viaTaskId}
                      </span>
                    ) : null}
                    {entry.originThread ? (
                      // A thread's name can be long: unlike the other chips, this one wraps.
                      <span
                        className="memory-chip"
                        data-provenance="thread"
                        title="The thread it was saved in"
                        style={{ whiteSpace: "normal", overflowWrap: "anywhere" }}
                      >
                        from {originThreadLabel(projects, projectSlug, entry.originThread)}
                      </span>
                    ) : null}
                    <span className="memory-chip">{MEMORY_BASIS_LABELS[entry.basis]}</span>
                    {entry.limitation !== "none_stated" ? (
                      <span className="memory-chip" data-limitation={entry.limitation}>
                        {MEMORY_LIMITATION_LABELS[entry.limitation]}
                      </span>
                    ) : null}
                    <span className="ns-memory-author">
                      @{entry.author} ({entry.authorRole}) · {formatShortDate(entry.createdAtMs)}
                    </span>
                  </div>
                  {entry.summary ? <p className="ns-memory-summary">{entry.summary}</p> : null}
                </li>
              ))}
            </ul>
          )}
        </section>
      </div>
    </section>
  );
}
