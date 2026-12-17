// Pure derivation and formatting helpers for the Owner Read-First Native Specs view (`[NS-03]`).

import type { MemoryAttempt } from "../../bindings/MemoryAttempt";
import type { MemoryBasis } from "../../bindings/MemoryBasis";
import type { MemoryKind } from "../../bindings/MemoryKind";
import type { MemoryLimitation } from "../../bindings/MemoryLimitation";
import type { MemoryVerdict } from "../../bindings/MemoryVerdict";
import type { NativeSpecPriority } from "../../bindings/NativeSpecPriority";
import type { NativeSpecStatus } from "../../bindings/NativeSpecStatus";
import type { NativeSpecSummary } from "../../bindings/NativeSpecSummary";
import type { NativeSpecView } from "../../bindings/NativeSpecView";
import type { SpecProgressView } from "../../bindings/SpecProgressView";
import type { TaskOutcome } from "../../bindings/TaskOutcome";
import type { TaskState } from "../../bindings/TaskState";

export type SpecStatusFilter = "all" | NativeSpecStatus;

export const STATUS_FILTERS: readonly { id: SpecStatusFilter; label: string }[] = [
  { id: "all", label: "All" },
  { id: "active", label: "Active" },
  { id: "paused", label: "Paused" },
  { id: "completed", label: "Completed" },
  { id: "archived", label: "Archived" },
];

export type DerivedBlocker =
  | {
      key: string;
      kind: "paused-spec";
      badge: string;
      ref: string;
      summary: string;
      meta?: string;
    }
  | {
      key: string;
      kind: "blocked-task";
      badge: string;
      ref: string;
      summary: string;
      meta?: string;
    }
  | {
      key: string;
      kind: "criterion-recheck";
      badge: string;
      ref: string;
      summary: string;
      meta?: string;
    };

/** Derives all active blockers for a spec directly from linked Board tasks and criteria recheck flags. */
export function deriveSpecBlockers(spec: NativeSpecView): DerivedBlocker[] {
  const blockers: DerivedBlocker[] = [];

  for (const task of spec.linkedTasks) {
    if (task.blockedByPausedSpec) {
      blockers.push({
        key: `paused:${task.id}`,
        kind: "paused-spec",
        badge: "Held by paused spec",
        ref: task.id,
        summary: task.title,
        ...(task.assignee ? { meta: `@${task.assignee} · ${taskStateLabel(task.state)}` } : { meta: taskStateLabel(task.state) }),
      });
    }
    if (task.outcome === "blocked") {
      blockers.push({
        key: `blocked:${task.id}`,
        kind: "blocked-task",
        badge: "Blocked task",
        ref: task.id,
        summary: task.title,
        ...(task.assignee ? { meta: `@${task.assignee} · ${taskStateLabel(task.state)}` } : { meta: taskStateLabel(task.state) }),
      });
    }
  }

  for (const criterion of spec.criteria) {
    if (criterion.needsRecheck) {
      blockers.push({
        key: `recheck:${criterion.seq}`,
        kind: "criterion-recheck",
        badge: "Needs recheck",
        ref: `#${criterion.seq}`,
        summary: criterion.text,
        ...(criterion.accepted && criterion.acceptedBy ? { meta: `Previously accepted by ${criterion.acceptedBy}` } : {}),
      });
    }
  }

  return blockers;
}

/** Computes a clamped 0..100 percentage for a progress bar. */
export function progressPercent(done: number, total: number): number {
  if (total <= 0) {
    return 0;
  }
  const clamped = Math.max(0, Math.min(done, total));
  return Math.round((clamped / total) * 100);
}

/** Picks the primary progress bar ratio for compact spec cards (criteria first, then tasks). */
export function cardProgressBar(progress: SpecProgressView): {
  done: number;
  total: number;
  pct: number;
  label: string;
} {
  if (progress.criteriaTotal > 0) {
    return {
      done: Math.min(progress.criteriaAccepted, progress.criteriaTotal),
      total: progress.criteriaTotal,
      pct: progressPercent(progress.criteriaAccepted, progress.criteriaTotal),
      label: `Criteria accepted: ${progress.criteriaAccepted} of ${progress.criteriaTotal}`,
    };
  }
  if (progress.tasksTotal > 0) {
    return {
      done: Math.min(progress.tasksFinished, progress.tasksTotal),
      total: progress.tasksTotal,
      pct: progressPercent(progress.tasksFinished, progress.tasksTotal),
      label: `Tasks finished: ${progress.tasksFinished} of ${progress.tasksTotal}`,
    };
  }
  return { done: 0, total: 0, pct: 0, label: "No criteria or tasks tracked yet" };
}

/** Counts specs per status filter bucket in a single pass. */
export function countByStatus(specs: readonly NativeSpecSummary[]): Record<SpecStatusFilter, number> {
  const counts: Record<SpecStatusFilter, number> = {
    all: specs.length,
    active: 0,
    paused: 0,
    completed: 0,
    archived: 0,
  };
  for (const spec of specs) {
    counts[spec.status] += 1;
  }
  return counts;
}

/** Updates one spec summary entry in place from a freshly returned `NativeSpecView`. */
export function patchSpecSummary(
  specs: readonly NativeSpecSummary[],
  updated: NativeSpecView,
): NativeSpecSummary[] {
  let replaced = false;
  const next = specs.map((item) => {
    if (item.slug !== updated.slug) {
      return item;
    }
    replaced = true;
    return {
      slug: updated.slug,
      title: updated.title,
      status: updated.status,
      priority: updated.priority,
      objective: updated.objective,
      progress: updated.progress,
      createdAtMs: updated.createdAtMs,
      updatedAtMs: updated.updatedAtMs,
    };
  });
  return replaced ? next : [...next];
}

export function statusLabel(status: NativeSpecStatus): string {
  switch (status) {
    case "active":
      return "Active";
    case "paused":
      return "Paused";
    case "completed":
      return "Completed";
    case "archived":
      return "Archived";
  }
}

export function priorityLabel(priority: NativeSpecPriority): string {
  switch (priority) {
    case "high":
      return "High";
    case "medium":
      return "Medium";
    case "low":
      return "Low";
  }
}

export function taskStateLabel(state: TaskState): string {
  switch (state) {
    case "backlog":
      return "Backlog";
    case "queued":
      return "Queued";
    case "working":
      return "Working";
    case "waiting":
      return "Waiting";
    case "lined":
      return "Lined up";
    case "done":
      return "Done";
    case "finished":
      return "Finished";
    case "checked":
      return "Checked";
    case "reopened":
      return "Reopened";
    case "cancelled":
      return "Cancelled";
  }
}

export function taskOutcomeLabel(outcome: TaskOutcome): string {
  switch (outcome) {
    case "success":
      return "Success";
    case "partial":
      return "Partial";
    case "blocked":
      return "Blocked";
  }
}

export function memoryKindLabel(kind: MemoryKind): string {
  switch (kind) {
    case "decision":
      return "Decision";
    case "finding":
      return "Finding";
    case "attempt":
      return "Attempt";
    case "verification":
      return "Verification";
  }
}

/**
 * Epistemic basis label per protocol contract (`MemoryBasis.ts`):
 * always `"author observed"` (never `"host verified"`) vs `"reported"`.
 */
export function memoryBasisLabel(basis: MemoryBasis): string {
  return basis === "observed" ? "author observed" : "reported";
}

export function memoryVerdictLabel(verdict: MemoryVerdict): string {
  switch (verdict) {
    case "pass":
      return "Pass";
    case "fail":
      return "Fail";
    case "inconclusive":
      return "Inconclusive";
    case "not_run":
      return "Not run";
  }
}

export function memoryAttemptLabel(attempt: MemoryAttempt): string {
  switch (attempt) {
    case "tried":
      return "Tried";
    case "failed":
      return "Failed";
    case "succeeded":
      return "Succeeded";
    case "cancelled":
      return "Cancelled";
  }
}

export function memoryLimitationLabel(limitation: MemoryLimitation): string | null {
  switch (limitation) {
    case "none_stated":
      return null;
    case "unknown":
      return "Scope unknown";
    case "partial":
      return "Partial scope";
    case "sample":
      return "Sample only";
    case "environment":
      return "Env-limited";
  }
}

export function milestoneStatusLabel(status: string): string {
  const cleaned = status.trim().replace(/[_-]+/g, " ");
  if (cleaned.length === 0) {
    return "Pending";
  }
  return cleaned.charAt(0).toUpperCase() + cleaned.slice(1);
}

/** Formats a host timestamp (ms since epoch) as compact UTC ISO date `YYYY-MM-DD`. */
export function formatShortDate(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) {
    return "—";
  }
  const d = new Date(ms);
  const year = d.getUTCFullYear();
  const month = String(d.getUTCMonth() + 1).padStart(2, "0");
  const day = String(d.getUTCDate()).padStart(2, "0");
  return `${year}-${month}-${day}`;
}
