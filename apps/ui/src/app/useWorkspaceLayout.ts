import { type KeyboardEvent, type PointerEvent, useEffect, useMemo, useRef, useState } from "react";
import {
  DIVIDER,
  dragAdjacentShares,
  type Folds,
  keepFolds,
  keepShares,
  keptFolds,
  keptShares,
  type Panel,
  presentColumns,
  resolveColumns,
  type ResolvedColumn,
  shareStorageKey,
  toggled,
  type WorkspaceColumn,
} from "./layout";

/**
 * The window's workspace columns: which are there, which are folded or railed, how wide each
 * is, and the splitters between them. Folds and widths are kept in this browser's storage;
 * railing for a narrow window is worked out, never kept.
 */
export function useWorkspaceLayout({
  hasBoard,
  hasCounsel,
  hasShownTerminals,
}: {
  hasBoard: boolean;
  hasCounsel: boolean;
  hasShownTerminals: boolean;
}) {
  const [folds, setFolds] = useState<Folds>(keptFolds);
  const [focusedColumn, setFocusedColumn] = useState<WorkspaceColumn | null>("board");
  const [sharesByKey, setSharesByKey] = useState<Record<string, Record<WorkspaceColumn, number>>>({});
  const [roomWidth, setRoomWidth] = useState<number>(() =>
    typeof window !== "undefined" && window.innerWidth > 0 ? Math.max(960, window.innerWidth - 224) : 1280,
  );
  const [resizing, setResizing] = useState(false);
  const dragRef = useRef<{
    leftId: WorkspaceColumn;
    rightId: WorkspaceColumn;
    startX: number;
    startResolved: ResolvedColumn[];
  } | null>(null);
  /** The `<main>` the columns are laid out in: its width is the room they share. */
  const main = useRef<HTMLElement>(null);

  useEffect(() => {
    const el = main.current;
    if (!el) return;
    const measure = () => {
      const w = Math.round(el.getBoundingClientRect().width);
      if (w > 0) {
        setRoomWidth(w);
      }
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const obs = new ResizeObserver(measure);
    obs.observe(el);
    return () => obs.disconnect();
  }, []);

  // Kept the same while the same columns are there: a board update does not lay out again.
  const present = useMemo<WorkspaceColumn[]>(
    () => (hasBoard ? presentColumns({ hasCounsel, hasShownTerminals }) : ["board"]),
    [hasBoard, hasCounsel, hasShownTerminals],
  );
  const presentKey = shareStorageKey(present);
  // Read from storage once per set of columns, not on every render (`P10`). `presentKey` names
  // `present` exactly, so it is the dependency.
  const activeShares = useMemo(
    () => sharesByKey[presentKey] ?? keptShares(present),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [sharesByKey, presentKey],
  );
  const resolved = useMemo(
    () => resolveColumns(present, folds, activeShares, roomWidth, focusedColumn),
    [present, folds, activeShares, roomWidth, focusedColumn],
  );

  const gridTemplateColumns = useMemo(() => {
    if (resolved.length === 0) return "minmax(0, 1fr)";
    const expandedCount = resolved.filter((c) => !c.collapsed).length;
    return resolved
      .map((col, idx) => {
        const track = col.collapsed
          ? `${col.widthPx}px`
          : expandedCount === 1
            ? "minmax(0, 1fr)"
            : `minmax(${col.minPx}px, ${col.widthPx}fr)`;
        return idx === 0 ? track : `${DIVIDER}px ${track}`;
      })
      .join(" ");
  }, [resolved]);

  const foldPanel = (panel: Panel) => {
    setFolds((was) => {
      const now = toggled(was, panel, present);
      keepFolds(now);
      return now;
    });
  };

  const toggleWorkspaceColumn = (col: ResolvedColumn) => {
    if (col.autoRailed && !col.userCollapsed) {
      // Expanding an auto-railed column focuses it without persisting a derived fold.
      setFocusedColumn(col.id);
      return;
    }
    const expanding = col.collapsed;
    foldPanel(col.id);
    if (expanding) {
      setFocusedColumn(col.id);
    }
  };

  const unfoldColumn = (colId: WorkspaceColumn) => {
    setFocusedColumn(colId);
    setFolds((was) => {
      if (!was[colId]) return was;
      const now = { ...was, [colId]: false };
      keepFolds(now);
      return now;
    });
  };

  const dividerHandlers = (dividerIndex: number) => {
    // Find nearest expanded column on each side of this divider.
    const leftExpanded = [...resolved.slice(0, dividerIndex)].reverse().find((c) => !c.collapsed);
    const rightExpanded = resolved.slice(dividerIndex).find((c) => !c.collapsed);
    const disabled = !leftExpanded || !rightExpanded;
    // The splitter's place, said as the left column's share of the two it divides (`P6`).
    const pair = (leftExpanded?.widthPx ?? 0) + (rightExpanded?.widthPx ?? 0);
    const percent = (px: number) => (pair > 0 ? Math.round((px / pair) * 100) : 50);
    return {
      disabled,
      leftId: leftExpanded?.id,
      rightId: rightExpanded?.id,
      value: {
        now: percent(leftExpanded?.widthPx ?? 0),
        min: percent(leftExpanded?.minPx ?? 0),
        max: 100 - percent(rightExpanded?.minPx ?? 0),
      },
      onPointerDown: (event: PointerEvent<HTMLDivElement>) => {
        if (disabled || !leftExpanded || !rightExpanded) return;
        event.preventDefault();
        try {
          event.currentTarget.setPointerCapture(event.pointerId);
        } catch {
          // Fallback without pointer capture.
        }
        dragRef.current = {
          leftId: leftExpanded.id,
          rightId: rightExpanded.id,
          startX: event.clientX,
          startResolved: resolved,
        };
        setResizing(true);
      },
      onPointerMove: (event: PointerEvent<HTMLDivElement>) => {
        const drag = dragRef.current;
        if (!drag) return;
        const next = dragAdjacentShares(drag.startResolved, drag.leftId, drag.rightId, event.clientX - drag.startX, activeShares);
        setSharesByKey((prev) => ({ ...prev, [presentKey]: next }));
      },
      onPointerUp: (event: PointerEvent<HTMLDivElement>) => {
        const drag = dragRef.current;
        if (!drag) return;
        dragRef.current = null;
        setResizing(false);
        const next = dragAdjacentShares(drag.startResolved, drag.leftId, drag.rightId, event.clientX - drag.startX, activeShares);
        setSharesByKey((prev) => ({ ...prev, [presentKey]: next }));
        keepShares(present, next);
      },
      onPointerCancel: () => {
        dragRef.current = null;
        setResizing(false);
      },
      onKeyDown: (event: KeyboardEvent<HTMLDivElement>) => {
        if (disabled || !leftExpanded || !rightExpanded) return;
        const step = event.key === "ArrowLeft" ? -32 : event.key === "ArrowRight" ? 32 : null;
        if (step === null) return;
        event.preventDefault();
        const next = dragAdjacentShares(resolved, leftExpanded.id, rightExpanded.id, step, activeShares);
        setSharesByKey((prev) => ({ ...prev, [presentKey]: next }));
        keepShares(present, next);
      },
    };
  };

  return {
    main,
    folds,
    present,
    resolved,
    gridTemplateColumns,
    resizing,
    setFocusedColumn,
    foldPanel,
    toggleWorkspaceColumn,
    unfoldColumn,
    dividerHandlers,
  };
}
