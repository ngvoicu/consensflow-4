// Permanent project removal dialog with atomic Native Specs export guard (`[NS-04]`).
// Preserves all existing RemoveProjectDialog behavior (folder untouched, same-folder peer notice)
// while gating removal on host-stored spec inventory, surfacing export warnings for explicit review
// BEFORE saving/deleting, and requiring a confirmed write to disk before EVER calling `projectRemove`.

import { useCallback, useEffect, useRef, useState } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import type { SpecExportBundle } from "../../bindings/SpecExportBundle";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import "../../styles/specs.css";
import { Dialog } from "../parts";
import { projectsInFolder, projectsNamed } from "../projectForms";
import {
  saveExportBundle,
  UNCONFIRMED_EXPORT_ERROR,
  type ExportSaveResult,
  type SaveExportFn,
} from "./exportBundle";

type BusyMode = null | "exporting" | "removing";
type DialogFeedback = { tone: "error" | "info"; text: string } | null;

type SpecInventory =
  | { kind: "loading" }
  | { kind: "ready"; count: number }
  | { kind: "unsupported" }
  | { kind: "error"; reason: string };

/**
 * Distinguishes genuinely unsupported legacy hosts (or minimal mock bridges returning `{ kind: "ok" }`
 * when capability state is unknown) from host/data/timeout errors that must keep deletion gated.
 * When the host explicitly advertised `"native-specs"` (`canNativeSpecs === true`), NO `nativeSpecList`
 * failure may be downgraded to `"unsupported"`.
 */
function isUnsupportedNativeSpecsError(reason: string, canNativeSpecs: boolean | undefined): boolean {
  if (canNativeSpecs === true) {
    return false;
  }
  if (/^the host answered ok$/i.test(reason.trim())) {
    return true;
  }
  return /(?:does not support native[- ]specs|native[- ]specs[^.]*not supported|unknown variant [`'"]?nativeSpecList[`'"]?|unknown board call|unrecognized board call)/i.test(
    reason,
  );
}

/**
 * Confirmation dialog for removing a project from ConsensFlow.
 * Ends any running terminals and deletes board/ledger state, host-stored specs, and host launch files;
 * never touches the project's folder or files on disk, nor another project in that folder.
 */
export function RemoveProjectDialog({
  bridge,
  project,
  projects = [],
  canNativeSpecs,
  onRemoved,
  onClose,
  saveExport,
}: {
  bridge: Bridge;
  project: ProjectView;
  /** Every project listed: those in this one's folder are named as left alone. */
  projects?: readonly ProjectView[] | undefined;
  /** Host `"native-specs"` capability when known (`false` skips probing older hosts). */
  canNativeSpecs?: boolean | undefined;
  onRemoved: (words: string) => void;
  onClose: () => void;
  /** Optional export saver override (used by tests for deterministic cancel/error/success coverage). */
  saveExport?: SaveExportFn | undefined;
}) {
  const [busyMode, setBusyMode] = useState<BusyMode>(null);
  const [inventory, setInventory] = useState<SpecInventory>(() =>
    canNativeSpecs === false ? { kind: "unsupported" } : { kind: "loading" },
  );
  const [feedback, setFeedback] = useState<DialogFeedback>(null);
  const [pendingWarningBundle, setPendingWarningBundle] = useState<SpecExportBundle | null>(null);
  const probeSeq = useRef(0);
  const sameFolderPeers = projectsInFolder(projects, project.dir, project.slug);
  const busy = busyMode !== null;

  const probeInventory = useCallback(async () => {
    const seq = ++probeSeq.current;
    if (canNativeSpecs === false) {
      setInventory({ kind: "unsupported" });
      return;
    }
    setInventory({ kind: "loading" });
    const answer = await ask(bridge, project.slug, { call: "nativeSpecList" });
    if (seq !== probeSeq.current) {
      return;
    }
    if (answer.ok && answer.reply.reply === "nativeSpecs") {
      setInventory({ kind: "ready", count: answer.reply.specs.length });
      return;
    }
    const reason = !answer.ok ? answer.why : "the host returned an unexpected specs list reply";
    if (isUnsupportedNativeSpecsError(reason, canNativeSpecs)) {
      setInventory({ kind: "unsupported" });
    } else {
      setInventory({ kind: "error", reason });
    }
  }, [bridge, project.slug, canNativeSpecs]);

  useEffect(() => {
    setFeedback(null);
    setPendingWarningBundle(null);
    void probeInventory();
    return () => {
      probeSeq.current += 1;
    };
  }, [probeInventory]);

  const specCount = inventory.kind === "ready" ? inventory.count : 0;
  const canDirectRemove = inventory.kind === "unsupported" || inventory.kind === "ready";
  const showExportAction =
    (inventory.kind === "ready" && inventory.count > 0) ||
    inventory.kind === "error" ||
    pendingWarningBundle !== null;
  const pendingWarnings = pendingWarningBundle?.warnings ?? [];

  const confirmDeleteOnly = async () => {
    if (busy || !canDirectRemove) {
      return;
    }
    setBusyMode("removing");
    setFeedback(null);
    setPendingWarningBundle(null);
    const answer = await ask(bridge, project.slug, { call: "projectRemove" });
    setBusyMode(null);
    if (!answer.ok) {
      setFeedback({ tone: "error", text: answer.why });
      return;
    }
    if (answer.reply.reply === "projectRemoved") {
      const note = answer.reply.all_ended
        ? `Removed ${project.name} from ConsensFlow. Its folder on disk was not touched.`
        : `Removed ${project.name} from ConsensFlow, though some terminal processes could not be confirmed ended.`;
      onRemoved(note);
    } else {
      onRemoved(`Removed ${project.name} from ConsensFlow.`);
    }
    onClose();
  };

  /**
   * Step 2 & 3 of atomic export-and-delete: requires a confirmed write to disk before EVER calling
   * `projectRemove`. If save is cancelled, unconfirmed, or fails/throws, the project stays intact.
   */
  const saveAndRemove = async (bundle: SpecExportBundle) => {
    setBusyMode("exporting");
    setFeedback(null);

    let saved: ExportSaveResult;
    try {
      saved = await saveExportBundle(bundle, {
        requireConfirmed: true,
        ...(saveExport ? { saveExport } : {}),
      });
    } catch (err) {
      saved = { ok: false, error: err instanceof Error ? err.message : String(err) };
    }

    if (!saved.ok || saved.confirmed !== true) {
      setBusyMode(null);
      if (!saved.ok && saved.cancelled) {
        setFeedback({
          tone: "info",
          text: `Export was cancelled. ${project.name} and its specs were kept intact.`,
        });
      } else if (!saved.ok && saved.unconfirmed) {
        setFeedback({
          tone: "error",
          text: `${saved.error ?? UNCONFIRMED_EXPORT_ERROR} ${project.name} and its specs were kept intact.`,
        });
      } else {
        const reason = !saved.ok ? (saved.error ?? "unknown error") : UNCONFIRMED_EXPORT_ERROR;
        setFeedback({
          tone: "error",
          text: `Could not save exported specs (${reason}). ${project.name} and its specs were kept intact.`,
        });
      }
      return;
    }

    // Confirmed write succeeded -> now permanently delete the project.
    setBusyMode("removing");
    const removed = await ask(bridge, project.slug, { call: "projectRemove" });
    setBusyMode(null);
    if (!removed.ok) {
      setFeedback({
        tone: "error",
        text: `Exported specs to ${saved.filename}, but removing ${project.name} failed: ${removed.why}`,
      });
      return;
    }
    setPendingWarningBundle(null);
    const warnings = bundle.warnings ?? [];
    const warningNote =
      warnings.length > 0 ? ` (${warnings.length} export ${warnings.length === 1 ? "warning" : "warnings"})` : "";
    if (removed.reply.reply === "projectRemoved") {
      const note = removed.reply.all_ended
        ? `Exported specs to ${saved.filename}${warningNote} and removed ${project.name} from ConsensFlow. Its folder on disk was not touched.`
        : `Exported specs to ${saved.filename}${warningNote} and removed ${project.name} from ConsensFlow, though some terminal processes could not be confirmed ended.`;
      onRemoved(note);
    } else {
      onRemoved(`Exported specs to ${saved.filename}${warningNote} and removed ${project.name} from ConsensFlow.`);
    }
    onClose();
  };

  /**
   * Step 1 of atomic export-and-delete: fetches the export bundle from the host.
   * If the bundle contains any warnings, STOPS before saving or deleting so the owner can review
   * warnings and explicitly choose "Continue export and delete" or Cancel.
   */
  const confirmExportAndDelete = async () => {
    if (busy || inventory.kind === "loading") {
      return;
    }
    if (pendingWarningBundle !== null) {
      await saveAndRemove(pendingWarningBundle);
      return;
    }

    setBusyMode("exporting");
    setFeedback(null);
    setPendingWarningBundle(null);

    const exported = await ask(bridge, project.slug, { call: "nativeSpecExport" });
    if (!exported.ok || exported.reply.reply !== "nativeSpecExport") {
      setBusyMode(null);
      const reason = !exported.ok ? exported.why : "the host returned an unexpected export reply";
      setFeedback({
        tone: "error",
        text: `Could not export specs (${reason}). ${project.name} and its specs were kept intact.`,
      });
      return;
    }

    const bundle = exported.reply.bundle;
    const warnings = bundle.warnings ?? [];
    if (warnings.length > 0) {
      setBusyMode(null);
      setPendingWarningBundle(bundle);
      return;
    }

    await saveAndRemove(bundle);
  };

  return (
    <Dialog kind="settings" labelledBy="remove-project-title" onClose={onClose} mayClose={() => !busy}>
      <div className="dialog-form">
        <h2 id="remove-project-title">Remove project</h2>
        <p className="dialog-help">
          Remove <strong>{project.name}</strong> from ConsensFlow? Running terminals for this project will be ended and
          its board, team, tasks, and message history deleted.
        </p>
        <p className="dialog-help">
          Your folder on disk (<code>{project.dir}</code>) and all files inside it will <strong>not</strong> be touched.
        </p>
        {inventory.kind === "loading" ? (
          <p className="dialog-help remove-specs-feedback" role="status">
            Checking for host-stored specs…
          </p>
        ) : null}
        {inventory.kind === "error" ? (
          <div className="dialog-refusal" role="alert">
            <p className="dialog-help">
              Could not check for host-stored specs ({inventory.reason}). Direct removal is disabled until this check
              succeeds so host-stored specs are not deleted without warning.
            </p>
            <div>
              <button
                type="button"
                className="quiet-button"
                disabled={busy}
                onClick={() => {
                  setFeedback(null);
                  setPendingWarningBundle(null);
                  void probeInventory();
                }}
              >
                Retry
              </button>
            </div>
          </div>
        ) : null}
        {specCount > 0 ? (
          <div className="remove-specs-warning" role="note">
            <strong>
              Permanently deletes {specCount} host-stored native {specCount === 1 ? "spec" : "specs"}.
            </strong>
            <span>
              Removing {project.name} permanently deletes {specCount === 1 ? "its native spec" : `all ${specCount} native specs`}{" "}
              stored on the host while leaving files on disk untouched. Export a portable Markdown copy first, or delete
              without exporting.
            </span>
          </div>
        ) : null}
        {sameFolderPeers.length > 0 ? (
          <p className="dialog-help shared-folder-note" role="note">
            {projectsNamed(sameFolderPeers)} {sameFolderPeers.length === 1 ? "works" : "work"} in this folder too.
            Removing {project.name} ({project.slug}) ends only its own terminals and deletes only its own board rows.
            The folder and {projectsNamed(sameFolderPeers)} are left untouched, and whatever{" "}
            {sameFolderPeers.length === 1 ? "it has" : "they have"} running keeps running.
          </p>
        ) : null}
        {pendingWarnings.length > 0 ? (
          <div className="remove-specs-warnings-list" role="alert">
            <strong>
              Review export {pendingWarnings.length === 1 ? "warning" : "warnings"} before saving and deleting (
              {pendingWarnings.length}):
            </strong>
            <ul>
              {pendingWarnings.map((warning, idx) => (
                <li key={idx}>{warning}</li>
              ))}
            </ul>
            <p className="dialog-help">
              No file has been saved and {project.name} has not been deleted yet. Confirm below to save the export and
              delete the project, or cancel to keep everything intact.
            </p>
          </div>
        ) : null}
        {feedback ? (
          <p
            className={feedback.tone === "error" ? "dialog-refusal" : "remove-specs-feedback"}
            role={feedback.tone === "error" ? "alert" : "status"}
          >
            {feedback.text}
          </p>
        ) : null}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" disabled={busy} autoFocus onClick={onClose}>
            Cancel
          </button>
          {showExportAction ? (
            <button
              type="button"
              className="primary-button"
              disabled={busy || inventory.kind === "loading"}
              aria-busy={busyMode === "exporting" || undefined}
              onClick={() => void confirmExportAndDelete()}
            >
              {busyMode === "exporting"
                ? "Exporting specs…"
                : pendingWarningBundle !== null
                  ? "Continue export and delete"
                  : "Export specs and delete"}
            </button>
          ) : null}
          <button
            type="button"
            className="danger-button"
            disabled={busy || !canDirectRemove}
            aria-busy={busyMode === "removing" || undefined}
            onClick={() => void confirmDeleteOnly()}
          >
            {busyMode === "removing" ? "Removing…" : "Remove project"}
          </button>
        </div>
      </div>
    </Dialog>
  );
}
