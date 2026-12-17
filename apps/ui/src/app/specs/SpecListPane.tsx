// Left-hand spec list and status filter pane for the Owner Read-First Native Specs view (`[NS-03]`).

import { useRef, type KeyboardEvent } from "react";
import type { NativeSpecSummary } from "../../bindings/NativeSpecSummary";
import {
  cardProgressBar,
  countByStatus,
  priorityLabel,
  STATUS_FILTERS,
  statusLabel,
  type SpecStatusFilter,
} from "./specHelpers";

export function SpecListPane({
  specs,
  filteredSpecs,
  statusFilter,
  selectedSlug,
  onFilterChange,
  onSelect,
}: {
  specs: readonly NativeSpecSummary[];
  filteredSpecs: readonly NativeSpecSummary[];
  statusFilter: SpecStatusFilter;
  selectedSlug: string | null;
  onFilterChange: (next: SpecStatusFilter) => void;
  onSelect: (slug: string) => void;
}) {
  const counts = countByStatus(specs);
  const listRef = useRef<HTMLUListElement>(null);

  const handleListKeyDown = (event: KeyboardEvent<HTMLUListElement>) => {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp" && event.key !== "Home" && event.key !== "End") {
      return;
    }
    const buttons = Array.from(listRef.current?.querySelectorAll<HTMLButtonElement>("button.ns-card") ?? []);
    if (buttons.length === 0) {
      return;
    }
    const current = buttons.indexOf(document.activeElement as HTMLButtonElement);
    if (current === -1) {
      return;
    }
    event.preventDefault();
    let targetIndex = current;
    if (event.key === "ArrowDown") {
      targetIndex = (current + 1) % buttons.length;
    } else if (event.key === "ArrowUp") {
      targetIndex = (current - 1 + buttons.length) % buttons.length;
    } else if (event.key === "Home") {
      targetIndex = 0;
    } else if (event.key === "End") {
      targetIndex = buttons.length - 1;
    }
    buttons[targetIndex]?.focus();
  };

  return (
    <aside className="ns-sidebar" aria-label="Project specs">
      <div className="ns-filters" role="group" aria-label="Filter specs by status">
        {STATUS_FILTERS.map((filter) => {
          const active = statusFilter === filter.id;
          const count = counts[filter.id];
          return (
            <button
              key={filter.id}
              type="button"
              className="ns-filter-pill"
              data-filter={filter.id}
              aria-pressed={active}
              onClick={() => onFilterChange(filter.id)}
            >
              <span>{filter.label}</span>
              <span className="ns-filter-count">{count}</span>
            </button>
          );
        })}
      </div>

      {filteredSpecs.length === 0 ? (
        <div className="ns-filter-empty">
          <p>No {statusFilter === "all" ? "" : `${statusFilter} `}specs.</p>
          {statusFilter !== "all" ? (
            <button type="button" className="quiet-button ns-reset-filter" onClick={() => onFilterChange("all")}>
              Show all ({specs.length})
            </button>
          ) : null}
        </div>
      ) : (
        <ul ref={listRef} className="ns-list" aria-label="Matching specs" onKeyDown={handleListKeyDown}>
          {filteredSpecs.map((spec) => {
            const isSelected = spec.slug === selectedSlug;
            const bar = cardProgressBar(spec.progress);
            const hasRecheck = spec.progress.criteriaRecheck > 0;
            return (
              <li key={spec.slug}>
                <button
                  type="button"
                  className="ns-card"
                  data-spec-slug={spec.slug}
                  data-status={spec.status}
                  data-selected={isSelected ? "true" : undefined}
                  aria-current={isSelected ? "true" : undefined}
                  onClick={() => onSelect(spec.slug)}
                >
                  <span className="ns-card-head">
                    <strong className="ns-card-title">{spec.title}</strong>
                    <span className="status-chip" data-status={spec.status}>
                      {statusLabel(spec.status)}
                    </span>
                  </span>
                  <span className="ns-card-meta">
                    <span className="ns-card-slug">{spec.slug}</span>
                    <span className="ns-priority" data-priority={spec.priority}>
                      {priorityLabel(spec.priority)}
                    </span>
                  </span>
                  <span className="ns-card-progress">
                    <span
                      className="ns-progress-track"
                      role="progressbar"
                      aria-label={bar.label}
                      aria-valuemin={0}
                      aria-valuemax={Math.max(1, bar.total)}
                      aria-valuenow={bar.done}
                    >
                      <span className="ns-progress-fill" style={{ width: `${bar.pct}%` }} />
                    </span>
                    <span className="ns-card-counts">
                      <span>
                        {spec.progress.criteriaAccepted}/{spec.progress.criteriaTotal} criteria
                      </span>
                      <span aria-hidden="true">·</span>
                      <span>
                        {spec.progress.tasksFinished}/{spec.progress.tasksTotal} tasks
                      </span>
                    </span>
                  </span>
                  {hasRecheck ? (
                    <span className="ns-recheck-pill">
                      Needs recheck · {spec.progress.criteriaRecheck}
                    </span>
                  ) : null}
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </aside>
  );
}
