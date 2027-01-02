// Main container for the Owner Read-First Native Specs UI (`[NS-03]`).
// Handles status filtering, spec selection, live detail fetches, Quick Pause/Resume,
// explicit acceptance toggles, and portable Markdown/ZIP export with warning transparency.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { NativeSpecSummary } from "../../bindings/NativeSpecSummary";
import type { NativeSpecView } from "../../bindings/NativeSpecView";
import type { ProjectView } from "../../bindings/ProjectView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import "../../styles/specs.css";
import { Problem } from "../parts";
import { saveExportBundle, type SaveExportFn } from "./exportBundle";
import { SpecDetailPane, type ExportFeedback } from "./SpecDetailPane";
import { patchSpecSummary, type SpecStatusFilter } from "./specHelpers";
import { SpecListPane } from "./SpecListPane";

export function NativeSpecsView({
  bridge,
  projectSlug,
  projects,
  archived,
  specs,
  loading,
  problem,
  refreshNonce,
  changeNonce,
  hasLegacySpecs,
  exportFeedback,
  exportingAll,
  onExportFeedback,
  onSwitchToLegacy,
  onSpecsUpdated,
  onChanged,
  saveExport,
}: {
  bridge: Bridge;
  projectSlug: string;
  projects: readonly ProjectView[];
  archived: boolean;
  specs: readonly NativeSpecSummary[];
  loading: boolean;
  problem: string | null;
  refreshNonce: number;
  /** Moved as the specs are read again on their own: the one shown is too, in place. */
  changeNonce: number;
  hasLegacySpecs: boolean;
  exportFeedback: ExportFeedback | null;
  exportingAll: boolean;
  onExportFeedback: (feedback: ExportFeedback | null) => void;
  onSwitchToLegacy: () => void;
  onSpecsUpdated: (next: NativeSpecSummary[]) => void;
  onChanged?: (() => void) | undefined;
  saveExport?: SaveExportFn | undefined;
}) {
  const [statusFilter, setStatusFilter] = useState<SpecStatusFilter>("all");
  const [selectedSlug, setSelectedSlug] = useState<string | null>(null);
  const [detail, setDetail] = useState<NativeSpecView | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailProblem, setDetailProblem] = useState<string | null>(null);
  const [actionProblem, setActionProblem] = useState<string | null>(null);
  const [togglingSlug, setTogglingSlug] = useState<string | null>(null);
  const [busyCriterion, setBusyCriterion] = useState<{ slug: string; seq: number } | null>(null);
  const [exportingSlug, setExportingSlug] = useState<string | null>(null);

  const detailSeq = useRef(0);
  const listSyncSeq = useRef(0);
  const selectionEpoch = useRef(0);
  const selectedSlugRef = useRef<string | null>(selectedSlug);
  selectedSlugRef.current = selectedSlug;
  const specsRef = useRef(specs);
  specsRef.current = specs;
  const mountedRef = useRef(true);
  const detailPaneRef = useRef<HTMLElement>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      detailSeq.current += 1;
      selectionEpoch.current += 1;
      listSyncSeq.current += 1;
    };
  }, []);

  const filteredSpecs = useMemo(
    () => (statusFilter === "all" ? specs : specs.filter((spec) => spec.status === statusFilter)),
    [specs, statusFilter],
  );

  // Keep a valid spec selected when the project's spec list loads or updates.
  useEffect(() => {
    if (specs.length === 0) {
      setSelectedSlug(null);
      setDetail(null);
      setDetailProblem(null);
      return;
    }
    setSelectedSlug((current) => {
      if (current !== null && specs.some((s) => s.slug === current)) {
        return current;
      }
      const matching = statusFilter === "all" ? specs : specs.filter((s) => s.status === statusFilter);
      return matching[0]?.slug ?? null;
    });
  }, [specs, statusFilter]);

  const handleFilterChange = useCallback(
    (next: SpecStatusFilter) => {
      setStatusFilter(next);
      const matching = next === "all" ? specs : specs.filter((spec) => spec.status === next);
      if (selectedSlug === null || !matching.some((s) => s.slug === selectedSlug)) {
        setSelectedSlug(matching[0]?.slug ?? null);
        onExportFeedback(null);
      }
    },
    [specs, selectedSlug, onExportFeedback],
  );

  const loadDetail = useCallback(
    async (slug: string, resetScroll: boolean) => {
      const seq = ++detailSeq.current;
      setDetailLoading(true);
      setDetailProblem(null);
      const answer = await ask(bridge, projectSlug, { call: "nativeSpecGet", slug });
      if (!mountedRef.current || seq !== detailSeq.current || selectedSlugRef.current !== slug) {
        return;
      }
      setDetailLoading(false);
      if (answer.ok && answer.reply.reply === "nativeSpec") {
        setDetail(answer.reply.spec);
        if (resetScroll && detailPaneRef.current) {
          detailPaneRef.current.scrollTop = 0;
        }
      } else if (!answer.ok) {
        setDetail(null);
        setDetailProblem(answer.why);
      } else {
        setDetail(null);
        setDetailProblem("The host returned an unexpected spec reply.");
      }
    },
    [bridge, projectSlug],
  );

  useEffect(() => {
    selectionEpoch.current += 1;
    if (!selectedSlug) {
      detailSeq.current += 1;
      setDetail(null);
      setDetailLoading(false);
      setDetailProblem(null);
      setActionProblem(null);
      return;
    }
    const isSlugChange = detail?.slug !== selectedSlug;
    if (isSlugChange) {
      // Clear stale spec detail immediately so controls for the previous spec cannot be clicked.
      setDetail(null);
      setDetailProblem(null);
    }
    setActionProblem(null);
    void loadDetail(selectedSlug, isSlugChange);
    // Re-fetch when selection changes or caller bumps refreshNonce.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedSlug, refreshNonce, loadDetail]);

  // Not by the effect above: it drops the outcome of an action under way, and clears a refusal.
  useEffect(() => {
    if (changeNonce > 0 && selectedSlugRef.current !== null) {
      void loadDetail(selectedSlugRef.current, false);
    }
  }, [changeNonce, loadDetail]);

  const syncListAfterMutation = useCallback(
    async (updated: NativeSpecView) => {
      const syncId = ++listSyncSeq.current;
      // Optimistically reflect updated status/progress immediately, then refresh full host list.
      onSpecsUpdated(patchSpecSummary(specsRef.current, updated));
      const refreshed = await ask(bridge, projectSlug, { call: "nativeSpecList" });
      if (!mountedRef.current || syncId !== listSyncSeq.current) {
        return;
      }
      if (refreshed.ok && refreshed.reply.reply === "nativeSpecs") {
        onSpecsUpdated(refreshed.reply.specs);
      }
      onChanged?.();
    },
    [bridge, projectSlug, onSpecsUpdated, onChanged],
  );

  const handleTogglePause = useCallback(
    async (target: NativeSpecView) => {
      if (archived || togglingSlug !== null || target.slug !== selectedSlugRef.current) {
        return;
      }
      const targetSlug = target.slug;
      const epoch = selectionEpoch.current;
      const nextStatus = target.status === "paused" ? "active" : "paused";
      setTogglingSlug(targetSlug);
      setActionProblem(null);
      const answer = await ask(bridge, projectSlug, {
        call: "nativeSpecSetStatus",
        slug: targetSlug,
        status: nextStatus,
      });
      if (!mountedRef.current) {
        return;
      }
      setTogglingSlug((curr) => (curr === targetSlug ? null : curr));
      const stillViewing = selectedSlugRef.current === targetSlug && selectionEpoch.current === epoch;
      if (!answer.ok) {
        if (stillViewing) {
          setActionProblem(answer.why);
        }
        return;
      }
      if (answer.reply.reply !== "nativeSpec") {
        if (stillViewing) {
          setActionProblem("The host returned an unexpected reply while updating spec status.");
        }
        return;
      }
      const updated = answer.reply.spec;
      if (stillViewing) {
        detailSeq.current += 1;
        setDetail(updated);
      }
      await syncListAfterMutation(updated);
    },
    [archived, togglingSlug, bridge, projectSlug, syncListAfterMutation],
  );

  const handleCriterionAccept = useCallback(
    async (target: NativeSpecView, seq: number, accepted: boolean) => {
      if (archived || busyCriterion !== null || target.slug !== selectedSlugRef.current) {
        return;
      }
      const targetSlug = target.slug;
      const epoch = selectionEpoch.current;
      setBusyCriterion({ slug: targetSlug, seq });
      setActionProblem(null);
      const answer = await ask(bridge, projectSlug, {
        call: "nativeSpecCriterionAccept",
        slug: targetSlug,
        seq,
        accepted,
      });
      if (!mountedRef.current) {
        return;
      }
      setBusyCriterion((curr) => (curr && curr.slug === targetSlug && curr.seq === seq ? null : curr));
      const stillViewing = selectedSlugRef.current === targetSlug && selectionEpoch.current === epoch;
      if (!answer.ok) {
        if (stillViewing) {
          setActionProblem(answer.why);
        }
        return;
      }
      if (answer.reply.reply !== "nativeSpec") {
        if (stillViewing) {
          setActionProblem("The host returned an unexpected reply while updating acceptance.");
        }
        return;
      }
      const updated = answer.reply.spec;
      if (stillViewing) {
        detailSeq.current += 1;
        setDetail(updated);
      }
      await syncListAfterMutation(updated);
    },
    [archived, busyCriterion, bridge, projectSlug, syncListAfterMutation],
  );

  const handleExportSpec = useCallback(
    async (slug: string) => {
      if (exportingSlug !== null || exportingAll || slug !== selectedSlugRef.current) {
        return;
      }
      const epoch = selectionEpoch.current;
      setExportingSlug(slug);
      onExportFeedback(null);
      const answer = await ask(bridge, projectSlug, { call: "nativeSpecExport", slug });
      if (!mountedRef.current) {
        return;
      }
      const stillViewing = () => selectedSlugRef.current === slug && selectionEpoch.current === epoch;
      if (!answer.ok || answer.reply.reply !== "nativeSpecExport") {
        setExportingSlug((curr) => (curr === slug ? null : curr));
        if (stillViewing()) {
          onExportFeedback({
            tone: "error",
            message: `Export failed: ${!answer.ok ? answer.why : "unexpected host reply."}`,
            warnings: [],
          });
        }
        return;
      }
      const bundle = answer.reply.bundle;
      const warnings = bundle.warnings ?? [];
      const saved = await saveExportBundle(bundle, { singleSlug: slug, saveExport });
      if (!mountedRef.current) {
        return;
      }
      setExportingSlug((curr) => (curr === slug ? null : curr));
      if (!stillViewing()) {
        return;
      }
      if (!saved.ok) {
        onExportFeedback({
          tone: saved.cancelled ? "info" : "error",
          message: saved.cancelled
            ? "Export cancelled."
            : `Export failed: ${saved.error ?? "could not save file."}`,
          warnings,
        });
        return;
      }
      onExportFeedback({
        tone: "ok",
        message: `Exported spec to ${saved.filename}.`,
        warnings,
      });
    },
    [exportingSlug, exportingAll, bridge, projectSlug, saveExport, onExportFeedback],
  );

  if (problem && specs.length === 0) {
    return (
      <div className="ns-empty-state">
        <Problem>{problem}</Problem>
      </div>
    );
  }

  if (loading && specs.length === 0) {
    return (
      <div className="ns-empty-state">
        <p className="specs-note">Loading specs…</p>
      </div>
    );
  }

  if (specs.length === 0) {
    return (
      <div className="ns-empty-state">
        <h3 className="ns-empty-title">No specs yet</h3>
        <p className="ns-empty-body">
          Specs are always available in every thread — no setup or toggle required. Ask your Chief in
          conversation to create one whenever structured tracking helps; simple tasks run directly without a spec.
        </p>
        {hasLegacySpecs ? (
          <div className="ns-empty-legacy">
            <p className="ns-empty-note">
              Existing files were found in the project&apos;s legacy <code>.specs/</code> folder on disk.
            </p>
            <button type="button" className="quiet-button" onClick={onSwitchToLegacy}>
              Open Legacy .specs/
            </button>
          </div>
        ) : null}
      </div>
    );
  }

  // Strictly match displayed detail to current selection so stale spec controls never render.
  const activeDetail = detail !== null && selectedSlug !== null && detail.slug === selectedSlug ? detail : null;
  const activeLoading = detailLoading || (selectedSlug !== null && activeDetail === null && detailProblem === null);

  return (
    <div className="ns-body">
      <SpecListPane
        specs={specs}
        filteredSpecs={filteredSpecs}
        statusFilter={statusFilter}
        selectedSlug={selectedSlug}
        onFilterChange={handleFilterChange}
        onSelect={(slug) => {
          if (slug !== selectedSlug) {
            setDetail(null);
            setDetailProblem(null);
            setActionProblem(null);
          }
          setSelectedSlug(slug);
          onExportFeedback(null);
        }}
      />
      <SpecDetailPane
        paneRef={detailPaneRef}
        projectSlug={projectSlug}
        projects={projects}
        selectedSlug={selectedSlug}
        spec={activeDetail}
        loading={activeLoading}
        problem={detailProblem}
        archived={archived}
        togglingStatus={activeDetail !== null && togglingSlug === activeDetail.slug}
        busyCriterionSeq={activeDetail !== null && busyCriterion?.slug === activeDetail.slug ? busyCriterion.seq : null}
        exporting={exportingAll || (activeDetail !== null && exportingSlug === activeDetail.slug)}
        actionProblem={actionProblem}
        exportFeedback={exportFeedback}
        onDismissExportFeedback={() => onExportFeedback(null)}
        onTogglePause={(target) => void handleTogglePause(target)}
        onCriterionAccept={(target, seq, accepted) => void handleCriterionAccept(target, seq, accepted)}
        onExportSpec={(slug) => void handleExportSpec(slug)}
      />
    </div>
  );
}
