import {
  type CSSProperties,
  type FocusEvent,
  type KeyboardEvent,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type { QuotaSourceView } from "../bindings/QuotaSourceView";
import { billingModeLabel, formatUsedPct, type QuotaMutationResult } from "./useQuotaStatus";
import { clockTime } from "./words";
import "../styles/quota.css";

/** Geometry of the 30×30 circular usage ring drawn around each provider icon. */
export const RING_CENTER = 16;
export const RING_RADIUS = 13;
export const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS;

const HOVER_LEAVE_DELAY_MS = 160;
const VIEWPORT_MARGIN_PX = 8;
const POPOVER_GAP_PX = 8;
const NARROW_BREAKPOINT_PX = 760;

export type RingTone = "unknown" | "unsupported" | "stale" | "limit" | "high" | "normal";

/** Whether a source has a verified finite consumption reading (`0..100% used`). */
export function isMeasuredSource(source: Pick<QuotaSourceView, "status" | "usedPct">): source is Pick<QuotaSourceView, "status"> & { usedPct: number } {
  return source.status === "measured" && typeof source.usedPct === "number" && Number.isFinite(source.usedPct);
}

/** Visual tone for a source ring and popover summary. */
export function quotaRingTone(source: QuotaSourceView): RingTone {
  if (source.status === "unsupported") return "unsupported";
  if (!isMeasuredSource(source)) return "unknown";
  if (source.atThreshold || source.usedPct >= 100) return "limit";
  if (source.freshness === "stale") return "stale";
  if (source.usedPct >= 80 || (source.threshold.enabled && source.usedPct >= Math.max(1, source.threshold.thresholdPct - 10))) {
    return "high";
  }
  return "normal";
}

/** Computes stroke dashoffset for a clockwise `% used` circle starting at 12 o'clock. */
export function ringStrokeDashoffset(usedPct: number): number {
  const clamped = Math.max(0, Math.min(100, usedPct));
  return RING_CIRCUMFERENCE * (1 - clamped / 100);
}

/**
 * Builds a clockwise SVG arc path starting at 12 o'clock for `usedPct` (`0..100`).
 * Used for stale readings so `stroke-dasharray` dashes only the measured arc.
 */
export function describeClockwiseArc(usedPct: number, cx = RING_CENTER, cy = RING_CENTER, r = RING_RADIUS): string {
  const clamped = Math.max(0, Math.min(100, usedPct));
  if (clamped <= 0) return "";
  if (clamped >= 99.95) {
    return `M ${cx} ${cy - r} A ${r} ${r} 0 1 1 ${cx} ${cy + r} A ${r} ${r} 0 1 1 ${cx} ${cy - r}`;
  }
  const rad = ((clamped / 100) * 360 - 90) * (Math.PI / 180);
  const ex = cx + r * Math.cos(rad);
  const ey = cy + r * Math.sin(rad);
  const largeArc = clamped > 50 ? 1 : 0;
  return `M ${cx} ${cy - r} A ${r} ${r} 0 ${largeArc} 1 ${ex.toFixed(2)} ${ey.toFixed(2)}`;
}

/** Radial tick mark coordinates on the ring circumference at `thresholdPct` (`% used`). */
export function thresholdTickLine(thresholdPct: number): { x1: number; y1: number; x2: number; y2: number } {
  const clamped = Math.max(1, Math.min(99, thresholdPct));
  const rad = ((clamped / 100) * 360 - 90) * (Math.PI / 180);
  const inner = RING_RADIUS - 2.3;
  const outer = RING_RADIUS + 2.3;
  return {
    x1: Number((RING_CENTER + inner * Math.cos(rad)).toFixed(2)),
    y1: Number((RING_CENTER + inner * Math.sin(rad)).toFixed(2)),
    x2: Number((RING_CENTER + outer * Math.cos(rad)).toFixed(2)),
    y2: Number((RING_CENTER + outer * Math.sin(rad)).toFixed(2)),
  };
}

/** Tooltip explaining what the explicit on-demand check does for passiveLive Claude Code. */
export const PASSIVE_CHECK_TOOLTIP =
  "Runs one short Claude Code request to read current usage windows (may use minimal quota and start a 5-hour window).";

/** Button labels and optional tooltip for a refreshable quota source. */
export function quotaRefreshButtonCopy(support: QuotaSourceView["support"]): {
  idleLabel: string;
  busyLabel: string;
  title: string | undefined;
} {
  if (support === "passiveLive") {
    return {
      idleLabel: "Check usage",
      busyLabel: "Checking…",
      title: PASSIVE_CHECK_TOOLTIP,
    };
  }
  return {
    idleLabel: "Refresh",
    busyLabel: "Refreshing…",
    title: undefined,
  };
}

/** Whether a source is currently busy for the active `refreshingScopes`. */
export function isQuotaSourceRefreshing(
  source: Pick<QuotaSourceView, "scopeKey" | "support">,
  refreshingScopes: ReadonlySet<string>,
): boolean {
  return refreshingScopes.has(source.scopeKey) || (source.support === "activePoll" && refreshingScopes.has("*"));
}

/** Accessible display title combining source label and optional non-secret profile label. */
export function sourceDisplayTitle(source: Pick<QuotaSourceView, "label" | "profileLabel">): string {
  return source.profileLabel ? `${source.label} (${source.profileLabel})` : source.label;
}

/** Accessible button name for a rail item using the `% used` convention and explicit Unknown state. */
export function quotaTriggerLabel(source: QuotaSourceView): string {
  const title = sourceDisplayTitle(source);
  if (source.status === "unsupported") {
    return `${title}: Unsupported`;
  }
  if (!isMeasuredSource(source)) {
    return `${title}: Unknown`;
  }
  const parts = [`${formatUsedPct(source.usedPct)} used`];
  if (source.atThreshold && source.threshold.enabled) {
    parts.push(`paused at ${source.threshold.thresholdPct}% threshold`);
  } else if (source.atThreshold) {
    parts.push("paused at threshold");
  }
  if (source.freshness === "stale") {
    parts.push("stale");
  }
  return `${title}: ${parts.join(", ")}`;
}

/** Plain freshness description using clock times (no ticking countdowns). */
export function freshnessSummary(source: Pick<QuotaSourceView, "freshness" | "observedAtMs">, nowMs: number): string {
  if (source.freshness === "fresh" && source.observedAtMs !== undefined) {
    return `Updated ${clockTime(source.observedAtMs, nowMs).text}`;
  }
  if (source.freshness === "stale") {
    return source.observedAtMs !== undefined
      ? `Stale · last updated ${clockTime(source.observedAtMs, nowMs).text}`
      : "Stale reading";
  }
  return "No reading yet";
}

/** Clean minimal inline SVG provider glyphs shared between the rail and Settings → Quota. */
export function ProviderGlyph({ provider, className = "quota-provider-icon" }: { provider: string; className?: string }) {
  switch (provider) {
    case "codex":
      // Minimal interlocking hexagonal blossom for Codex / OpenAI.
      return (
        <svg className={className} viewBox="0 0 16 16" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M8 2.4 12.6 5.1v5.8L8 13.6 3.4 10.9V5.1Z" />
          <path d="M8 2.4v5.6m4.6-2.9L8 8m4.6 2.9L8 8m0 5.6V8M3.4 10.9 8 8M3.4 5.1 8 8" opacity="0.65" />
          <circle cx="8" cy="8" r="1.3" fill="currentColor" stroke="none" />
        </svg>
      );
    case "gemini":
      // Crisp 4-point Antigravity Gemini star.
      return (
        <svg className={className} viewBox="0 0 16 16" width="13" height="13" fill="currentColor" aria-hidden="true">
          <path d="M8 2.1c.55 3.15 2.75 5.35 5.9 5.9-3.15.55-5.35 2.75-5.9 5.9-.55-3.15-2.75-5.35-5.9-5.9 3.15-.55 5.35-2.75 5.9-5.9Z" />
        </svg>
      );
    case "agy-3p":
      // Crisp diamond prism + secondary spark for Antigravity 3P (Claude/GPT bucket).
      return (
        <svg className={className} viewBox="0 0 16 16" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="1.35" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M7.2 3.1 11.4 8l-4.2 4.9L3 8Z" />
          <path d="M12.6 2.6v2.8M11.2 4h2.8" />
        </svg>
      );
    case "claude":
      // Minimal 8-ray sunburst spark for Claude / Anthropic.
      return (
        <svg className={className} viewBox="0 0 16 16" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="1.45" strokeLinecap="round" aria-hidden="true">
          <path d="M8 2.3v3.1M8 10.6v3.1M2.3 8h3.1M10.6 8h3.1M4 4l2.2 2.2M9.8 9.8 12 12M12 4 9.8 6.2M6.2 9.8 4 12" />
        </svg>
      );
    default:
      // Clean fallback gauge glyph for any other verified provider.
      return (
        <svg className={className} viewBox="0 0 16 16" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <circle cx="8" cy="8" r="4.8" />
          <path d="M8 8 10.6 5.4" />
          <circle cx="8" cy="8" r="1.1" fill="currentColor" stroke="none" />
        </svg>
      );
  }
}

/** Circular SVG usage ring (`% used` clockwise from 12 o'clock) with optional threshold tick. */
function UsageRing({ source, tone }: { source: QuotaSourceView; tone: RingTone }) {
  const measured = isMeasuredSource(source);
  const tick = source.threshold.enabled ? thresholdTickLine(source.threshold.thresholdPct) : null;
  const staleArcPath = measured && source.freshness === "stale" ? describeClockwiseArc(source.usedPct) : null;

  return (
    <svg className="quota-ring" viewBox="0 0 32 32" width="30" height="30" aria-hidden="true">
      <circle
        className={measured ? "quota-ring-track" : "quota-ring-track quota-ring-unknown"}
        cx={RING_CENTER}
        cy={RING_CENTER}
        r={RING_RADIUS}
      />
      {measured && source.freshness !== "stale" ? (
        <circle
          className="quota-ring-arc"
          data-tone={tone}
          data-used-pct={Math.max(0, Math.min(100, source.usedPct))}
          cx={RING_CENTER}
          cy={RING_CENTER}
          r={RING_RADIUS}
          strokeDasharray={RING_CIRCUMFERENCE}
          strokeDashoffset={ringStrokeDashoffset(source.usedPct)}
          transform={`rotate(-90 ${RING_CENTER} ${RING_CENTER})`}
        />
      ) : null}
      {measured && source.freshness === "stale" && staleArcPath ? (
        <path
          className="quota-ring-arc"
          data-tone={tone}
          data-stale="true"
          data-used-pct={Math.max(0, Math.min(100, source.usedPct))}
          d={staleArcPath}
        />
      ) : null}
      {tick ? (
        <line
          className="quota-ring-tick"
          data-threshold-pct={source.threshold.thresholdPct}
          x1={tick.x1}
          y1={tick.y1}
          x2={tick.x2}
          y2={tick.y2}
        />
      ) : null}
    </svg>
  );
}

/** Clamps the floating detail popover inside the viewport for wide, medium, short, and narrow windows. */
function computePopoverPosition(
  triggerRect: DOMRect,
  popoverWidth: number,
  popoverHeight: number,
  viewportWidth: number,
  viewportHeight: number,
): { top: number; left: number; placement: "right" | "below" } {
  const width = popoverWidth > 0 ? popoverWidth : 284;
  const height = popoverHeight > 0 ? popoverHeight : 220;
  const maxLeft = Math.max(VIEWPORT_MARGIN_PX, viewportWidth - width - VIEWPORT_MARGIN_PX);
  const maxTop = Math.max(VIEWPORT_MARGIN_PX, viewportHeight - height - VIEWPORT_MARGIN_PX);

  if (viewportWidth <= NARROW_BREAKPOINT_PX) {
    const rawLeft = triggerRect.left;
    const rawTop = triggerRect.bottom + POPOVER_GAP_PX;
    return {
      left: Math.max(VIEWPORT_MARGIN_PX, Math.min(rawLeft, maxLeft)),
      top: Math.max(VIEWPORT_MARGIN_PX, Math.min(rawTop, maxTop)),
      placement: "below",
    };
  }

  const rawLeft = triggerRect.right + POPOVER_GAP_PX;
  const rawTop = triggerRect.top - 4;
  return {
    left: Math.max(VIEWPORT_MARGIN_PX, Math.min(rawLeft, maxLeft)),
    top: Math.max(VIEWPORT_MARGIN_PX, Math.min(rawTop, maxTop)),
    placement: "right",
  };
}

export function QuotaRail({
  sources,
  refreshingScopes,
  onRefresh,
  onConfigure,
}: {
  sources: readonly QuotaSourceView[];
  refreshingScopes: ReadonlySet<string>;
  onRefresh: (scopeKey: string) => Promise<QuotaMutationResult>;
  onConfigure: (scopeKey: string) => void;
}) {
  const railRef = useRef<HTMLElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);
  const triggerRefs = useRef(new Map<string, HTMLButtonElement>());
  const leaveTimerRef = useRef<number | undefined>(undefined);
  const pointerDownScopeRef = useRef<string | null>(null);
  const suppressNextFocusScopeRef = useRef<string | null>(null);
  const focusPopoverOnPinRef = useRef<string | null>(null);

  const [hoveredScope, setHoveredScope] = useState<string | null>(null);
  const [focusedScope, setFocusedScope] = useState<string | null>(null);
  const [pinnedScope, setPinnedScope] = useState<string | null>(null);
  const [refreshError, setRefreshError] = useState<{ scopeKey: string; message: string } | null>(null);
  const [popoverPos, setPopoverPos] = useState<{ top: number; left: number; placement: "right" | "below" }>({
    top: VIEWPORT_MARGIN_PX,
    left: 48,
    placement: "right",
  });

  const baseId = useId();
  const activeScope = pinnedScope ?? focusedScope ?? hoveredScope;
  const activeSource = activeScope !== null ? (sources.find((one) => one.scopeKey === activeScope) ?? null) : null;

  const cancelLeaveTimer = useCallback(() => {
    if (leaveTimerRef.current !== undefined) {
      window.clearTimeout(leaveTimerRef.current);
      leaveTimerRef.current = undefined;
    }
  }, []);

  const closeAll = useCallback(() => {
    cancelLeaveTimer();
    focusPopoverOnPinRef.current = null;
    setPinnedScope(null);
    setFocusedScope(null);
    setHoveredScope(null);
    setRefreshError(null);
  }, [cancelLeaveTimer]);

  useEffect(() => cancelLeaveTimer, [cancelLeaveTimer]);

  // Clear popover state if its source disappears.
  useEffect(() => {
    if (activeScope !== null && activeSource === null) {
      closeAll();
    }
  }, [activeScope, activeSource, closeAll]);

  // Reposition popover whenever active source changes or the window resizes/scrolls.
  useLayoutEffect(() => {
    if (!activeSource) return;
    const trigger = triggerRefs.current.get(activeSource.scopeKey);
    if (!trigger) return;

    const update = () => {
      const triggerRect = trigger.getBoundingClientRect();
      const pop = popoverRef.current;
      const popRect = pop?.getBoundingClientRect();
      const vw = window.innerWidth || 1280;
      const vh = window.innerHeight || 800;
      setPopoverPos(
        computePopoverPosition(
          triggerRect,
          popRect?.width || pop?.offsetWidth || 284,
          popRect?.height || pop?.offsetHeight || 220,
          vw,
          vh,
        ),
      );
    };

    update();
    window.addEventListener("resize", update);
    window.addEventListener("scroll", update, true);
    return () => {
      window.removeEventListener("resize", update);
      window.removeEventListener("scroll", update, true);
    };
  }, [activeSource, sources]);

  // Move focus into the popover's first actionable control when activated via Enter/Space/click
  // so Tab/Shift+Tab reach Configure… and Refresh without jumping to the next source trigger.
  useLayoutEffect(() => {
    if (pinnedScope === null || focusPopoverOnPinRef.current !== pinnedScope) return;
    const pop = popoverRef.current;
    if (!pop) return;
    focusPopoverOnPinRef.current = null;
    const firstAction =
      pop.querySelector<HTMLElement>(".quota-configure-btn:not(:disabled)") ??
      pop.querySelector<HTMLElement>('button:not([disabled]):not([tabindex="-1"])');
    firstAction?.focus({ preventScroll: true });
  }, [pinnedScope, activeSource]);

  // Dismiss on Escape or outside pointer press.
  useEffect(() => {
    if (!activeSource) return;
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      event.preventDefault();
      event.stopPropagation();
      const scopeToFocus = activeSource.scopeKey;
      const focusInsidePopover = popoverRef.current?.contains(document.activeElement) ?? false;
      const wasPinned = pinnedScope === scopeToFocus;
      closeAll();
      if (focusInsidePopover || wasPinned) {
        const trigger = triggerRefs.current.get(scopeToFocus);
        if (trigger && document.activeElement !== trigger) {
          suppressNextFocusScopeRef.current = scopeToFocus;
          trigger.focus({ preventScroll: true });
        }
      }
    };
    const onPointerDown = (event: Event) => {
      const target = event.target;
      if (target instanceof Node && railRef.current?.contains(target)) return;
      closeAll();
    };
    document.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("pointerdown", onPointerDown, true);
    document.addEventListener("mousedown", onPointerDown, true);
    return () => {
      document.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("pointerdown", onPointerDown, true);
      document.removeEventListener("mousedown", onPointerDown, true);
    };
  }, [activeSource, pinnedScope, closeAll]);

  const handleItemEnter = (scopeKey: string) => {
    cancelLeaveTimer();
    if (pinnedScope !== null && pinnedScope !== scopeKey) {
      return;
    }
    setHoveredScope(scopeKey);
  };

  const handleItemLeave = () => {
    cancelLeaveTimer();
    leaveTimerRef.current = window.setTimeout(() => {
      leaveTimerRef.current = undefined;
      setHoveredScope(null);
    }, HOVER_LEAVE_DELAY_MS);
  };

  const handleTriggerFocus = (scopeKey: string) => {
    if (suppressNextFocusScopeRef.current === scopeKey) {
      suppressNextFocusScopeRef.current = null;
      return;
    }
    if (pointerDownScopeRef.current === scopeKey) {
      return;
    }
    if (pinnedScope !== null && pinnedScope !== scopeKey) {
      setPinnedScope(null);
    }
    setFocusedScope(scopeKey);
  };

  const handleTriggerClick = (scopeKey: string) => {
    pointerDownScopeRef.current = null;
    cancelLeaveTimer();
    if (pinnedScope === scopeKey) {
      closeAll();
    } else {
      focusPopoverOnPinRef.current = scopeKey;
      setPinnedScope(scopeKey);
      setFocusedScope(null);
      setHoveredScope(null);
      setRefreshError(null);
    }
  };

  const handlePopoverKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "Tab" || !event.shiftKey || !activeSource) return;
    const pop = popoverRef.current;
    if (!pop) return;
    const focusables = Array.from(pop.querySelectorAll<HTMLElement>('button:not([disabled]):not([tabindex="-1"])'));
    if (focusables.length > 0 && document.activeElement === focusables[0]) {
      // Shift+Tab from the first popover button returns cleanly to the activating trigger
      // rather than landing on a later source trigger in the rail.
      event.preventDefault();
      const scope = activeSource.scopeKey;
      setPinnedScope(null);
      setHoveredScope(null);
      triggerRefs.current.get(scope)?.focus({ preventScroll: true });
    }
  };

  const handleRailBlur = (event: FocusEvent<HTMLElement>) => {
    const next = event.relatedTarget;
    if (next instanceof Node && railRef.current?.contains(next)) {
      return;
    }
    setFocusedScope(null);
    if (next !== null) {
      setPinnedScope(null);
    }
  };

  const handleRailKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const target = event.target;
    if (!(target instanceof HTMLButtonElement) || !target.classList.contains("quota-trigger")) {
      return;
    }
    if (sources.length === 0) return;
    const currentIndex = sources.findIndex((one) => one.scopeKey === target.dataset.scope);
    if (currentIndex < 0) return;

    let nextIndex: number | null = null;
    if (event.key === "ArrowDown" || event.key === "ArrowRight") {
      nextIndex = (currentIndex + 1) % sources.length;
    } else if (event.key === "ArrowUp" || event.key === "ArrowLeft") {
      nextIndex = (currentIndex - 1 + sources.length) % sources.length;
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = sources.length - 1;
    }
    if (nextIndex === null) return;
    event.preventDefault();
    const nextSource = sources[nextIndex];
    if (!nextSource) return;
    pointerDownScopeRef.current = null;
    triggerRefs.current.get(nextSource.scopeKey)?.focus();
  };

  const handleRefresh = async (scopeKey: string) => {
    setRefreshError(null);
    const result = await onRefresh(scopeKey);
    if (!result.ok && result.error) {
      setRefreshError({ scopeKey, message: result.error });
    }
  };

  if (sources.length === 0) {
    return null;
  }

  const nowMs = Date.now();
  const activePopoverId = activeSource
    ? `${baseId}-popover-${activeSource.scopeKey.replace(/[^a-zA-Z0-9_-]/g, "_")}`
    : undefined;
  const activeTitleId = activePopoverId ? `${activePopoverId}-title` : undefined;
  const activeMeasured = activeSource ? isMeasuredSource(activeSource) : false;
  const activeTone = activeSource ? quotaRingTone(activeSource) : "unknown";
  const activeRefreshing = activeSource !== null && isQuotaSourceRefreshing(activeSource, refreshingScopes);
  const activeRefreshCopy = activeSource !== null ? quotaRefreshButtonCopy(activeSource.support) : null;
  const activeError =
    activeSource !== null && refreshError?.scopeKey === activeSource.scopeKey ? refreshError.message : null;

  return (
    <aside className="quota-rail" aria-label="Quota usage" ref={railRef} onBlur={handleRailBlur}>
      <div className="quota-rail-list" role="group" aria-label="Verified quota sources" onKeyDown={handleRailKeyDown}>
        {sources.map((source) => {
          const measured = isMeasuredSource(source);
          const tone = quotaRingTone(source);
          const isOpen = activeSource?.scopeKey === source.scopeKey;
          const isPinned = pinnedScope === source.scopeKey;

          return (
            <div
              key={source.scopeKey}
              className="quota-rail-item"
              data-scope={source.scopeKey}
              onMouseEnter={() => handleItemEnter(source.scopeKey)}
              onMouseLeave={handleItemLeave}
            >
              <button
                ref={(node) => {
                  if (node) triggerRefs.current.set(source.scopeKey, node);
                  else triggerRefs.current.delete(source.scopeKey);
                }}
                type="button"
                className="quota-trigger"
                data-scope={source.scopeKey}
                data-provider={source.provider}
                data-status={measured ? "measured" : source.status}
                data-freshness={source.freshness}
                data-tone={tone}
                data-at-threshold={source.atThreshold ? "true" : undefined}
                data-active={isOpen ? "true" : undefined}
                data-pinned={isPinned ? "true" : undefined}
                aria-label={quotaTriggerLabel(source)}
                aria-expanded={isOpen}
                aria-controls={isOpen ? activePopoverId : undefined}
                onPointerDown={() => {
                  pointerDownScopeRef.current = source.scopeKey;
                }}
                onMouseDown={() => {
                  pointerDownScopeRef.current = source.scopeKey;
                }}
                onFocus={() => handleTriggerFocus(source.scopeKey)}
                onClick={() => handleTriggerClick(source.scopeKey)}
              >
                <UsageRing source={source} tone={tone} />
                <span className="quota-trigger-glyph" aria-hidden="true">
                  <ProviderGlyph provider={source.provider} />
                </span>
                {source.atThreshold ? (
                  <span className="quota-cue quota-cue-limit" data-cue="at-threshold" aria-hidden="true">
                    <svg viewBox="0 0 8 8" width="8" height="8" fill="currentColor">
                      <rect x="1.75" y="1.5" width="1.6" height="5" rx="0.5" />
                      <rect x="4.65" y="1.5" width="1.6" height="5" rx="0.5" />
                    </svg>
                  </span>
                ) : null}
                {source.freshness === "stale" ? (
                  <span className="quota-cue quota-cue-stale" data-cue="stale" aria-hidden="true" />
                ) : null}
              </button>
            </div>
          );
        })}
      </div>

      {activeSource && activePopoverId && activeTitleId ? (
        <div
          ref={popoverRef}
          id={activePopoverId}
          role="region"
          aria-labelledby={activeTitleId}
          className="quota-popover"
          data-placement={popoverPos.placement}
          style={{ top: `${popoverPos.top}px`, left: `${popoverPos.left}px` } as CSSProperties}
          onKeyDown={handlePopoverKeyDown}
          onMouseEnter={cancelLeaveTimer}
          onMouseLeave={handleItemLeave}
        >
          <div className="quota-popover-head">
            <div className="quota-popover-title-wrap">
              <ProviderGlyph provider={activeSource.provider} className="quota-popover-icon" />
              <div className="quota-popover-titles">
                <h3 id={activeTitleId} className="quota-popover-title">
                  {activeSource.label}
                </h3>
                {activeSource.profileLabel ? <span className="quota-popover-profile">{activeSource.profileLabel}</span> : null}
              </div>
            </div>
            <span className="quota-billing-badge" data-billing={activeSource.billingMode}>
              {billingModeLabel(activeSource.billingMode)}
            </span>
          </div>

          <div className="quota-popover-summary" data-tone={activeTone}>
            <span className="quota-popover-overall">
              {activeMeasured
                ? `${formatUsedPct(activeSource.usedPct!)} used`
                : activeSource.status === "unsupported"
                  ? "Unsupported"
                  : "Unknown"}
            </span>
            <div className="quota-popover-cues">
              {activeSource.atThreshold ? (
                <span className="quota-state-pill" data-state="at-threshold">
                  <span className="quota-state-mark quota-state-mark-pause" aria-hidden="true" />
                  Paused at limit
                </span>
              ) : null}
              {activeSource.freshness === "stale" ? (
                <span className="quota-state-pill" data-state="stale">
                  <span className="quota-state-mark quota-state-mark-stale" aria-hidden="true" />
                  Stale
                </span>
              ) : null}
            </div>
          </div>

          {activeSource.windows.length > 0 ? (
            <ul className="quota-windows" aria-label="Usage windows">
              {activeSource.windows.map((win) => {
                const pct = Math.max(0, Math.min(100, win.usedPct));
                const reset = win.resetsAtMs !== undefined ? clockTime(win.resetsAtMs, nowMs) : null;
                const winTone =
                  activeSource.threshold.enabled && pct >= activeSource.threshold.thresholdPct
                    ? "limit"
                    : activeSource.freshness === "stale"
                      ? "stale"
                      : pct >= 80
                        ? "high"
                        : "normal";
                return (
                  <li key={win.id} className="quota-window">
                    <div className="quota-window-head">
                      <span className="quota-window-label">{win.label}</span>
                      <span className="quota-window-pct">{formatUsedPct(pct)} used</span>
                    </div>
                    <div className="quota-window-bar" aria-hidden="true">
                      <span className="quota-window-fill" data-tone={winTone} style={{ width: `${pct}%` }} />
                      {activeSource.threshold.enabled ? (
                        <span
                          className="quota-window-tick"
                          style={{ left: `${Math.max(1, Math.min(99, activeSource.threshold.thresholdPct))}%` }}
                        />
                      ) : null}
                    </div>
                    {reset ? (
                      <span className="quota-window-reset">
                        Resets <time dateTime={new Date(reset.ms).toISOString()}>{reset.text}</time>
                      </span>
                    ) : null}
                  </li>
                );
              })}
            </ul>
          ) : null}

          <p className="quota-popover-freshness">{freshnessSummary(activeSource, nowMs)}</p>
          {activeSource.detail ? <p className="quota-popover-detail">{activeSource.detail}</p> : null}

          <div className="quota-popover-threshold">
            <span>
              {activeSource.threshold.enabled
                ? `Reserve threshold: ${activeSource.threshold.thresholdPct}% used${activeSource.atThreshold ? " (paused at limit)" : ""}`
                : "Reserve threshold: Off"}
            </span>
          </div>

          {activeError ? (
            <p className="quota-popover-error" role="alert">
              {activeError}
            </p>
          ) : null}

          <div className="quota-popover-actions">
            <button
              type="button"
              className="quiet-button quota-configure-btn"
              onClick={() => {
                closeAll();
                onConfigure(activeSource.scopeKey);
              }}
            >
              Configure…
            </button>
            {activeSource.canRefresh && activeRefreshCopy ? (
              <button
                type="button"
                className="quiet-button quota-refresh-btn"
                title={activeRefreshCopy.title}
                disabled={activeRefreshing}
                onClick={() => void handleRefresh(activeSource.scopeKey)}
              >
                {activeRefreshing ? activeRefreshCopy.busyLabel : activeRefreshCopy.idleLabel}
              </button>
            ) : null}
          </div>
        </div>
      ) : null}
    </aside>
  );
}
