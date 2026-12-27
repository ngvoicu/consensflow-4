// Permanent project or thread removal dialog with atomic Native Specs export guard (`[NS-04]`).
// Accepts either a single project/thread (`project`) or a list of threads (`targets`, e.g. all
// threads of a parent project). Freezes the target snapshot on open, fetches fresh exports across
// every target at confirm time, saves ONE confirmed export BEFORE calling `projectRemove` on the
// first thread, and removes threads sequentially (stopping on first error with clear reporting).

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import type { SpecExportBundle } from "../../bindings/SpecExportBundle";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import "../../styles/specs.css";
import { Dialog } from "../parts";
import {
  hasSiblingThreads,
  listed,
  parentPeersInFolder,
  parentLabel,
  parentsOf,
  projectsInFolder,
  projectsNamed,
  projectSaid,
  sameProjectDir,
  threadLabel,
} from "../projectForms";
import {
  safeFileStem,
  saveCombinedExportBundles,
  saveExportBundle,
  UNCONFIRMED_EXPORT_ERROR,
  type ExportSaveResult,
  type SaveExportFn,
} from "./exportBundle";
import { type RemovalSession, useRemovalGuard } from "./useRemovalGuard";

type BusyMode = null | "exporting" | "removing";
type DialogFeedback = { tone: "error" | "info"; text: string } | null;

type SpecInventory =
  | { kind: "loading" }
  | { kind: "ready"; count: number }
  | { kind: "unsupported" }
  | { kind: "error"; reason: string };

interface FetchedExport {
  target: ProjectView;
  bundle: SpecExportBundle;
}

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
 * Confirmation dialog for removing a project, a thread, or a multi-thread parent project from ConsensFlow.
 * Ends any running terminals and deletes board/ledger state, host-stored specs, and host launch files;
 * never touches the project's folder or files on disk, nor another project in that folder.
 */
export function RemoveProjectDialog({
  bridge,
  session,
  project,
  targets,
  parentName,
  projects: liveProjects,
  canThreads,
  canNativeSpecs,
  onBusyChange,
  onRemoved,
  onClose,
  saveExport,
}: {
  bridge: Bridge;
  /** Present in the window, where the same bridge can switch hosts. */
  session?: RemovalSession;
  /** Single project/thread to remove (shorthand for a 1-element `targets`). */
  project?: ProjectView | undefined;
  /** One or more threads to remove sequentially (e.g. every thread of a parent project). */
  targets?: readonly ProjectView[] | undefined;
  /** Present when removing the whole parent, even if it has just one thread. */
  parentName?: string | undefined;
  /** Every project listed: those left alone in the same folder are named. */
  projects?: readonly ProjectView[] | undefined;
  /** Only thread-aware hosts distinguish thread removal from project removal. */
  canThreads?: boolean;
  /** Host `"native-specs"` capability when known (`false` skips probing older hosts). */
  canNativeSpecs?: boolean | undefined;
  /** Notified synchronously when exporting or removing starts/ends so callers do not auto-close mid-removal. */
  onBusyChange?: ((busy: boolean) => void) | undefined;
  onRemoved: (words: string, removedSlugs?: string[]) => void;
  onClose: () => void;
  /** Optional export saver override (used by tests for deterministic cancel/error/success coverage). */
  saveExport?: SaveExportFn | undefined;
}) {
  // Freeze target snapshot on mount so live project list refreshes mid-removal never shrink counts or labels.
  const [snapshot] = useState(() => {
    const list = targets?.length ? targets : project ? [project] : [];
    const context = liveProjects ?? list;
    const parent = parentsOf(context).find((one) => one.threads.some((thread) => thread.slug === list[0]?.slug));
    const workspaceName = parent ? parentLabel(context, parent) : parentName ?? list[0]?.workspace?.name;
    return { list, context, workspaceName, sessionScope: session?.scope, connectionGen: session?.connectionGen };
  });
  const { list, connectionGen, workspaceName } = snapshot;
  const projects = liveProjects ?? list;
  const { check, run, remove, mounted, sessionProblem } = useRemovalGuard(bridge, session, snapshot, projects);
  const invalid = check();
  const context = invalid ? snapshot.context : projects;

  const only = list[0];
  const isMulti = list.length > 1;
  const isThread = !isMulti && parentName === undefined && only !== undefined && (canThreads ?? only.workspace !== undefined);
  const lastThread = isThread && !hasSiblingThreads(context, only);
  const keepSiblings = isThread && !lastThread;
  const projectName = parentName !== undefined || isMulti ? workspaceName : only?.name;
  const singleLabel = isThread ? projectSaid(snapshot.context, only) : projectName ?? "this project";
  const subjectName = isThread ? threadLabel(snapshot.context, only) : singleLabel;
  const primaryDir = only?.dir ?? "";

  const [busyMode, setBusyMode] = useState<BusyMode>(null);
  const onBusyChangeRef = useRef(onBusyChange);
  onBusyChangeRef.current = onBusyChange;
  const setBusy = useCallback((mode: BusyMode) => {
    setBusyMode(mode);
    onBusyChangeRef.current?.(mode !== null);
  }, []);
  useEffect(() => () => onBusyChangeRef.current?.(false), []);

  const [inventory, setInventory] = useState<SpecInventory>(() =>
    canNativeSpecs === false ? { kind: "unsupported" } : { kind: "loading" },
  );
  const [feedback, setFeedback] = useState<DialogFeedback>(null);
  const [pendingWarningExports, setPendingWarningExports] = useState<FetchedExport[] | null>(null);
  const probeSeq = useRef(0);
  const busy = busyMode !== null;

  /** Ignore late replies to a closed dialog. Keep any refusal on the dialog it belongs to. */
  const stopped = (problem: string | null) => {
    if (!mounted.current) return true;
    if (!problem) return false;
    setBusy(null);
    setFeedback({ tone: "error", text: problem });
    return true;
  };

  const targetSlugs = useMemo(() => new Set(list.map((one) => one.slug)), [list]);
  const sameFolderPeers = useMemo(() => {
    if (!only) return [];
    if (isMulti) {
      return context.filter((one) => !targetSlugs.has(one.slug) && list.some((t) => sameProjectDir(one.dir, t.dir)));
    }
    if (isThread) {
      return parentPeersInFolder(context, only);
    }
    return projectsInFolder(context, only.dir, only.slug);
  }, [only, isMulti, isThread, context, targetSlugs, list]);
  const sameFolderPeerParents = useMemo(() => parentsOf(sameFolderPeers), [sameFolderPeers]);
  const peerNames = only?.workspace ? listed(sameFolderPeerParents.map((peer) => parentLabel(snapshot.context, peer))) : projectsNamed(sameFolderPeers);
  const onePeer = sameFolderPeerParents.length === 1;

  const probeInventory = useCallback(async () => {
    const seq = ++probeSeq.current;
    if (canNativeSpecs === false || list.length === 0) {
      setInventory({ kind: "unsupported" });
      return;
    }
    setInventory({ kind: "loading" });
    let totalCount = 0;
    let allUnsupported = true;
    for (const item of list) {
      const problem = check();
      if (problem) {
        setInventory({ kind: "error", reason: problem });
        return;
      }
      const answer = await ask(bridge, item.slug, { call: "nativeSpecList" }, connectionGen);
      if (seq !== probeSeq.current) {
        return;
      }
      const changed = check();
      if (changed) {
        setInventory({ kind: "error", reason: changed });
        return;
      }
      if (answer.ok && answer.reply.reply === "nativeSpecs") {
        allUnsupported = false;
        totalCount += answer.reply.specs.length;
        continue;
      }
      const reason = !answer.ok ? answer.why : "the host returned an unexpected specs list reply";
      if (!isUnsupportedNativeSpecsError(reason, canNativeSpecs)) {
        setInventory({ kind: "error", reason });
        return;
      }
    }
    if (allUnsupported) {
      setInventory({ kind: "unsupported" });
    } else {
      setInventory({ kind: "ready", count: totalCount });
    }
  }, [bridge, list, canNativeSpecs, check, connectionGen]);

  useEffect(() => {
    setFeedback(null);
    setPendingWarningExports(null);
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
    pendingWarningExports !== null;
  const pendingWarnings = useMemo(() => {
    if (!pendingWarningExports) return [];
    return pendingWarningExports.flatMap(({ target, bundle }) =>
      (bundle.warnings ?? []).map((warning) => (isMulti ? `${threadLabel(list, target)}: ${warning}` : warning)),
    );
  }, [pendingWarningExports, isMulti, list]);

  const removeSequentially = async (exported?: { filename: string; warningCount: number }) => {
    setBusy("removing");
    const removedSlugs: string[] = [];
    let allEnded = true;

    for (const item of list) {
      const answer = await remove(item, keepSiblings);
      // The item itself can be gone before its reply. Check the original session now,
      // and the remaining targets before the next request.
      if (stopped(sessionProblem())) return;
      if (!answer.ok) {
        setBusy(null);
        const itemLabel = isMulti ? threadLabel(list, item) : singleLabel;
        if (removedSlugs.length === 0) {
          if (exported) {
            setFeedback({
              tone: "error",
              text: `Exported specs to ${exported.filename}, but removing ${itemLabel} failed: ${answer.why}`,
            });
          } else {
            setFeedback({ tone: "error", text: answer.why });
          }
          return;
        }
        const prefix = exported
          ? `Exported specs to ${exported.filename} and removed ${removedSlugs.length} of ${list.length} threads.`
          : `Removed ${removedSlugs.length} of ${list.length} threads.`;
        onRemoved(`${prefix} ${itemLabel} was not removed: ${answer.why}`, removedSlugs);
        onClose();
        return;
      }
      if (!answer.allEnded) allEnded = false;
      removedSlugs.push(item.slug);
    }

    setBusy(null);
    setPendingWarningExports(null);

    const warningNote =
      exported && exported.warningCount > 0
        ? ` (${exported.warningCount} export ${exported.warningCount === 1 ? "warning" : "warnings"})`
        : "";
    const ending = allEnded ? ". Its folder on disk was not touched." : ", though some terminal processes could not be confirmed ended.";
    const target = isMulti ? `${subjectName} (${list.length} threads)` : singleLabel;
    const action = exported ? `Exported specs to ${exported.filename}${warningNote} and removed` : "Removed";
    const words = `${action} ${target} from ConsensFlow${ending}`;
    if (isMulti) onRemoved(words, removedSlugs);
    else onRemoved(words);
    onClose();
  };

  const confirmDeleteOnly = async () => {
    if (busy || !canDirectRemove || list.length === 0) {
      return;
    }
    setFeedback(null);
    setPendingWarningExports(null);
    await removeSequentially();
  };

  /**
   * Step 2 & 3 of atomic export-and-delete: saves ONE confirmed export (single-thread bundle or
   * combined multi-thread ZIP with `<slug>/...` folders) BEFORE calling `projectRemove` on the
   * first thread. If saving is cancelled, unconfirmed, or fails/throws, EVERY thread stays intact.
   */
  const saveAllAndRemove = async (fetched: readonly FetchedExport[]) => {
    setBusy("exporting");
    setFeedback(null);

    const nonEmpty = fetched.filter(({ bundle }) => bundle.files.length > 0);
    const warningCount = fetched.reduce((sum, one) => sum + (one.bundle.warnings?.length ?? 0), 0);

    if (isMulti && nonEmpty.length === 0) {
      await removeSequentially();
      return;
    }

    const save = (): Promise<ExportSaveResult> => {
      const options = { requireConfirmed: true, saveExport };
      if (isMulti) {
        const rawStem = (parentName ?? only?.workspace?.name ?? only?.slug ?? "project").toLowerCase();
        const archiveStem = safeFileStem(rawStem, safeFileStem(only?.slug ?? "project", "project"));
        return saveCombinedExportBundles(nonEmpty.map(({ bundle }) => bundle), archiveStem, options);
      }
      return saveExportBundle(fetched[0]!.bundle, options);
    };
    let saved: ExportSaveResult;
    try {
      const result = await run(keepSiblings, save);
      if ("why" in result) {
        stopped(result.why);
        return;
      }
      saved = result;
    } catch (err) {
      saved = { ok: false, error: err instanceof Error ? err.message : String(err) };
    }

    if (stopped(check(keepSiblings))) return;
    if (!saved.ok || saved.confirmed !== true) {
      setBusy(null);
      const keptSubject = isMulti ? `${subjectName} and its specs` : `${singleLabel} and its specs`;
      if (!saved.ok && saved.cancelled) {
        setFeedback({
          tone: "info",
          text: `Export was cancelled. ${keptSubject} were kept intact.`,
        });
      } else if (!saved.ok && saved.unconfirmed) {
        setFeedback({
          tone: "error",
          text: `${saved.error ?? UNCONFIRMED_EXPORT_ERROR} ${keptSubject} were kept intact.`,
        });
      } else {
        const reason = !saved.ok ? (saved.error ?? "unknown error") : UNCONFIRMED_EXPORT_ERROR;
        setFeedback({
          tone: "error",
          text: `Could not save exported specs (${reason}). ${keptSubject} were kept intact.`,
        });
      }
      return;
    }

    await removeSequentially({ filename: saved.filename, warningCount });
  };

  /**
   * Step 1 of atomic export-and-delete: fetches fresh `nativeSpecExport` bundles for EVERY target
   * thread at confirm time (so specs added while the dialog was open are never missed), skipping
   * empty bundles in multi-thread mode. If any bundle contains warnings, STOPS before saving or
   * deleting so the owner can review warnings and explicitly choose "Continue export and delete".
   */
  const confirmExportAndDelete = async () => {
    if (busy || inventory.kind === "loading" || list.length === 0) {
      return;
    }
    if (pendingWarningExports !== null) {
      await saveAllAndRemove(pendingWarningExports);
      return;
    }

    setBusy("exporting");
    setFeedback(null);
    setPendingWarningExports(null);

    const fetched: FetchedExport[] = [];
    for (const target of list) {
      const exported = await run(keepSiblings, () => ask(bridge, target.slug, { call: "nativeSpecExport" }, connectionGen));
      if (stopped(check(keepSiblings))) return;
      if (!exported.ok || exported.reply.reply !== "nativeSpecExport") {
        setBusy(null);
        const reason = !exported.ok ? exported.why : "the host returned an unexpected export reply";
        const keptSubject = isMulti ? `${subjectName} and its specs` : `${singleLabel} and its specs`;
        setFeedback({
          tone: "error",
          text: `Could not export specs (${reason}). ${keptSubject} were kept intact.`,
        });
        return;
      }
      const bundle = exported.reply.bundle;
      if (bundle.projectSlug !== target.slug || (bundle.specCount > 0 && bundle.files.length === 0)) {
        const reason = bundle.projectSlug !== target.slug
          ? "the host returned an export for a different project"
          : `${threadLabel(list, target)} returned no files for ${bundle.specCount} specs`;
        stopped(`Could not export specs (${reason}). ${subjectName} and its specs were kept intact.`);
        return;
      }
      if (isMulti && bundle.files.length === 0 && !bundle.warnings?.length) continue;
      fetched.push({ target, bundle });
    }

    const hasWarnings = fetched.some(({ bundle }) => (bundle.warnings?.length ?? 0) > 0);
    if (hasWarnings) {
      setBusy(null);
      setPendingWarningExports(fetched);
      return;
    }

    if (fetched.length === 0) {
      await removeSequentially();
      return;
    }

    await saveAllAndRemove(fetched);
  };

  const heading = isThread ? "Remove thread" : "Remove project";
  const removeButtonLabel = busyMode === "removing" ? "Removing…" : heading;

  return (
    <Dialog kind="settings" labelledBy="remove-project-title" onClose={onClose} mayClose={() => !busy}>
      <div className="dialog-form">
        <h2 id="remove-project-title">
          {heading}{parentName !== undefined && workspaceName !== parentName ? ` · ${workspaceName}` : ""}
        </h2>
        {isMulti ? (
          <p className="dialog-help">
            Remove <strong>{subjectName}</strong> and all {list.length} of its threads (
            {listed(list.map((one) => threadLabel(list, one)))}) from ConsensFlow? Running terminals for these threads will be
            ended and their boards, teams, tasks, and message history deleted.
          </p>
        ) : isThread ? (
          <>
            <p className="dialog-help">
              Remove thread <strong>{subjectName}</strong> from <strong>{workspaceName}</strong>? Running
              terminals for this thread will be ended and its board, team, tasks, and message history deleted.
              {!lastThread && ` Other threads in ${workspaceName} are left untouched.`}
            </p>
            {lastThread ? (
              <p className="remove-last-thread" id="remove-last-thread" role="note">
                <strong>Removing the last thread will delete the entire project “{workspaceName}” from ConsensFlow.</strong>
              </p>
            ) : null}
          </>
        ) : (
          <p className="dialog-help">
            Remove <strong>{singleLabel}</strong> from ConsensFlow? Running terminals for this project will be ended and
            its board, team, tasks, and message history deleted.
          </p>
        )}
        <p className="dialog-help">
          Your folder on disk (<code>{primaryDir}</code>) and all files inside it will <strong>not</strong> be touched.
        </p>
        {inventory.kind === "loading" ? (
          <p className="dialog-help remove-specs-feedback" role="status">
            Checking for host-stored specs…
          </p>
        ) : null}
        {inventory.kind === "error" && !invalid ? (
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
                  setPendingWarningExports(null);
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
              Permanently deletes {specCount} host-stored native {specCount === 1 ? "spec" : "specs"}
              {isMulti ? ` across ${list.length} threads` : ""}.
            </strong>
            <span>
              Removing {subjectName} permanently deletes{" "}
              {specCount === 1 ? "its native spec" : `all ${specCount} native specs`} stored on the host while leaving
              files on disk untouched. Export a portable Markdown copy first, or delete without exporting.
            </span>
          </div>
        ) : null}
        {sameFolderPeers.length > 0 && only ? (
          <p className="dialog-help shared-folder-note" role="note">
            {peerNames} {onePeer ? "works" : "work"} in this folder too.
            Removing {only.workspace ? singleLabel : `${singleLabel} (${only.slug})`} ends only its own terminals and deletes only its own board rows.
            The folder and {peerNames} are left untouched, and whatever {onePeer ? "it has" : "they have"} running keeps running.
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
              No file has been saved and {subjectName} has not been deleted yet. Confirm below to save the export and
              delete {isThread ? "the thread" : "the project"}, or cancel to keep everything intact.
            </p>
          </div>
        ) : null}
        {invalid && !busy ? (
          <p className="dialog-refusal" role="alert">{invalid}</p>
        ) : feedback ? (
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
              disabled={busy || Boolean(invalid) || inventory.kind === "loading"}
              aria-describedby={lastThread ? "remove-last-thread" : undefined}
              aria-busy={busyMode === "exporting" || undefined}
              onClick={() => void confirmExportAndDelete()}
            >
              {busyMode === "exporting"
                ? "Exporting specs…"
                : pendingWarningExports !== null
                  ? "Continue export and delete"
                  : "Export specs and delete"}
            </button>
          ) : null}
          <button
            type="button"
            className="danger-button"
            disabled={busy || Boolean(invalid) || !canDirectRemove}
            aria-describedby={lastThread ? "remove-last-thread" : undefined}
            aria-busy={busyMode === "removing" || undefined}
            onClick={() => void confirmDeleteOnly()}
          >
            {removeButtonLabel}
          </button>
        </div>
      </div>
    </Dialog>
  );
}
