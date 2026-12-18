// Owner Preview-First Native Specs Import Modal (`[NS-05]`).
// Supports read-only Legacy `.specs/` folder import and offline `.zip`/Markdown bundle upload,
// ALWAYS running `nativeSpecImportPreview` before enabling explicit `nativeSpecImportApply`.

import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type ChangeEvent,
  type DragEvent,
  type FormEvent,
  type KeyboardEvent,
} from "react";
import type { SpecExportFile } from "../../bindings/SpecExportFile";
import type { SpecImportCollisionPolicy } from "../../bindings/SpecImportCollisionPolicy";
import type { SpecImportItemPreview } from "../../bindings/SpecImportItemPreview";
import type { SpecImportPreview } from "../../bindings/SpecImportPreview";
import type { SpecImportResult } from "../../bindings/SpecImportResult";
import type { SpecImportSource } from "../../bindings/SpecImportSource";
import type { SpecImportUnsupportedFile } from "../../bindings/SpecImportUnsupportedFile";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { Dialog, Problem } from "../parts";
import { readImportFiles } from "./importBundle";
import { priorityLabel, statusLabel } from "./specHelpers";

type SourceMode = "legacyFolder" | "portableBundle";

interface PickedBundleState {
  sourceLabel: string;
  files: SpecExportFile[];
  localUnsupported: SpecImportUnsupportedFile[];
  localWarnings: string[];
  readError: string | null;
}

export interface SpecImportModalProps {
  bridge: Bridge;
  projectSlug: string;
  projectName: string;
  defaultFolder?: string | undefined;
  onImported: (result: SpecImportResult) => void;
  onClose: () => void;
}

/** Detects capability/version refusal errors from older hosts that lack Native Specs import. */
function isUnsupportedImportHostError(reason: string): boolean {
  const trimmed = reason.trim();
  if (/^the host answered ok$/i.test(trimmed)) {
    return true;
  }
  return /(?:does not support native[- ]specs import|native[- ]specs[- ]import[^.]*not supported|native spec import not implemented|unknown variant [`'"]?nativeSpecImport(?:Preview|Apply)[`'"]?|unknown board call|unrecognized board call)/i.test(
    trimmed,
  );
}

function formatHostUnsupportedMessage(rawWhy: string): string {
  if (/^the host answered ok$/i.test(rawWhy.trim())) {
    return "This host does not support Native Specs import yet. Upgrade the host to import specs into ConsensFlow.";
  }
  return rawWhy;
}

function mergeUnsupportedFiles(
  primary: readonly SpecImportUnsupportedFile[],
  secondary: readonly SpecImportUnsupportedFile[],
): SpecImportUnsupportedFile[] {
  const merged: SpecImportUnsupportedFile[] = [];
  const seen = new Set<string>();
  for (const item of [...primary, ...secondary]) {
    const key = `${item.path}\0${item.reason}`;
    if (!seen.has(key)) {
      seen.add(key);
      merged.push(item);
    }
  }
  return merged;
}

function mergeWarnings(primary: readonly string[], secondary: readonly string[]): string[] {
  const merged: string[] = [];
  const seen = new Set<string>();
  for (const item of [...primary, ...secondary]) {
    if (!seen.has(item)) {
      seen.add(item);
      merged.push(item);
    }
  }
  return merged;
}

function normalizeFolderInput(raw: string): string {
  const trimmed = raw.trim();
  return trimmed.length > 0 ? trimmed : ".specs";
}

function makeLegacySource(folder: string): SpecImportSource {
  return { kind: "legacyFolder", folder: normalizeFolderInput(folder) };
}

function itemActionMeta(
  item: SpecImportItemPreview,
  checked: boolean,
): { action: "import" | "overwrite" | "skip" | "excluded"; label: string } {
  if (!item.willImport) {
    return { action: "skip", label: "Will skip" };
  }
  if (!checked) {
    return { action: "excluded", label: "Excluded" };
  }
  if (item.alreadyExists) {
    return { action: "overwrite", label: "Will overwrite" };
  }
  return { action: "import", label: "Will import" };
}

export function SpecImportModal({
  bridge,
  projectSlug,
  projectName,
  defaultFolder = ".specs",
  onImported,
  onClose,
}: SpecImportModalProps) {
  const titleId = useId();
  const idPrefix = useId();
  const legacyTabId = useId();
  const bundleTabId = useId();
  const folderInputId = useId();
  const folderHelpId = useId();
  const fileInputId = useId();
  const fileHelpId = useId();
  const skipRadioId = useId();
  const overwriteRadioId = useId();

  const legacyTabRef = useRef<HTMLButtonElement>(null);
  const bundleTabRef = useRef<HTMLButtonElement>(null);

  const initialFolder = normalizeFolderInput(defaultFolder);
  const [sourceMode, setSourceMode] = useState<SourceMode>("legacyFolder");
  const [folderInput, setFolderInput] = useState(initialFolder);
  const [previewedFolder, setPreviewedFolder] = useState<string | null>(null);
  const [pickedBundle, setPickedBundle] = useState<PickedBundleState | null>(null);
  const [dragOver, setDragOver] = useState(false);

  const [collision, setCollision] = useState<SpecImportCollisionPolicy>("skipExisting");
  const [readingFiles, setReadingFiles] = useState(false);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [preview, setPreview] = useState<SpecImportPreview | null>(null);
  const [previewedSource, setPreviewedSource] = useState<SpecImportSource | null>(null);
  const [previewedCollision, setPreviewedCollision] = useState<SpecImportCollisionPolicy | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [hostUnsupported, setHostUnsupported] = useState<string | null>(null);

  // Tracks slugs explicitly unchecked by the owner for the current import source.
  const [deselectedSlugs, setDeselectedSlugs] = useState<ReadonlySet<string>>(() => new Set());

  const [applying, setApplying] = useState(false);
  const [applyError, setApplyError] = useState<string | null>(null);
  const [applyResult, setApplyResult] = useState<SpecImportResult | null>(null);

  const readSeq = useRef(0);
  const previewSeq = useRef(0);
  const collisionRef = useRef<SpecImportCollisionPolicy>(collision);
  collisionRef.current = collision;
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      readSeq.current += 1;
      previewSeq.current += 1;
    };
  }, []);

  const runPreview = useCallback(
    async (
      source: SpecImportSource,
      nextCollision: SpecImportCollisionPolicy,
      options?: { resetSelection?: boolean; legacyFolderValue?: string },
    ) => {
      const seq = ++previewSeq.current;
      setPreviewLoading(true);
      setPreviewedCollision(null);
      setPreviewError(null);
      setHostUnsupported(null);
      setApplyError(null);
      setApplyResult(null);
      if (options?.resetSelection) {
        setDeselectedSlugs(new Set());
      }
      if (source.kind === "legacyFolder") {
        setPreviewedFolder(options?.legacyFolderValue ?? normalizeFolderInput(source.folder ?? ".specs"));
      }
      if (source.kind === "portableBundle") {
        const encodedBytes = new TextEncoder().encode(JSON.stringify(source.files)).byteLength;
        if (encodedBytes > 960 * 1024) {
          setPreviewLoading(false);
          setPreview(null);
          setPreviewedSource(null);
          setPreviewedCollision(null);
          setPreviewError(
            "This portable bundle exceeds the host's 1 MiB IPC frame limit. Import a smaller batch or import directly from the project's local .specs/ folder.",
          );
          return;
        }
      }

      const answer = await ask(bridge, projectSlug, {
        call: "nativeSpecImportPreview",
        source,
        collision: nextCollision,
      });

      if (!mountedRef.current || seq !== previewSeq.current) {
        return;
      }
      setPreviewLoading(false);

      if (answer.ok && answer.reply.reply === "nativeSpecImportPreview") {
        setPreview(answer.reply.preview);
        setPreviewedSource(source);
        setPreviewedCollision(nextCollision);
        return;
      }

      setPreview(null);
      setPreviewedSource(null);
      setPreviewedCollision(null);
      const why = !answer.ok ? answer.why : "The host returned an unexpected import preview reply.";
      if (isUnsupportedImportHostError(why)) {
        setHostUnsupported(formatHostUnsupportedMessage(why));
      } else {
        setPreviewError(why);
      }
    },
    [bridge, projectSlug],
  );

  // Auto-preview the default Legacy `.specs/` folder on mount.
  useEffect(() => {
    void runPreview(makeLegacySource(initialFolder), "skipExisting", {
      resetSelection: true,
      legacyFolderValue: initialFolder,
    });
  }, [initialFolder, runPreview]);

  const activeLocalUnsupported = useMemo(
    () => (sourceMode === "portableBundle" ? (pickedBundle?.localUnsupported ?? []) : []),
    [sourceMode, pickedBundle],
  );

  const activeLocalWarnings = useMemo(
    () => (sourceMode === "portableBundle" ? (pickedBundle?.localWarnings ?? []) : []),
    [sourceMode, pickedBundle],
  );

  const mergedPreviewUnsupported = useMemo(
    () => mergeUnsupportedFiles(preview?.unsupportedFiles ?? [], activeLocalUnsupported),
    [preview, activeLocalUnsupported],
  );

  const mergedPreviewWarnings = useMemo(
    () => mergeWarnings(preview?.warnings ?? [], activeLocalWarnings),
    [preview, activeLocalWarnings],
  );

  const mergedResultUnsupported = useMemo(
    () => mergeUnsupportedFiles(applyResult?.unsupportedFiles ?? [], activeLocalUnsupported),
    [applyResult, activeLocalUnsupported],
  );

  const mergedResultWarnings = useMemo(
    () => mergeWarnings(applyResult?.warnings ?? [], activeLocalWarnings),
    [applyResult, activeLocalWarnings],
  );

  const importableSlugs = useMemo(
    () => (preview ? preview.specs.filter((item) => item.willImport).map((item) => item.slug) : []),
    [preview],
  );

  const selectedImportableSlugs = useMemo(
    () => importableSlugs.filter((slug) => !deselectedSlugs.has(slug)),
    [importableSlugs, deselectedSlugs],
  );

  const normalizedFolder = normalizeFolderInput(folderInput);
  const folderDirty =
    sourceMode === "legacyFolder" && previewedFolder !== null && normalizedFolder !== previewedFolder;

  const handleSourceSwitch = useCallback(
    (next: SourceMode) => {
      if (applying || next === sourceMode) {
        return;
      }
      // Cancel any in-flight file read and any in-flight preview.
      readSeq.current += 1;
      previewSeq.current += 1;
      setSourceMode(next);
      setReadingFiles(false);
      setPreviewLoading(false);
      setPreview(null);
      setPreviewedSource(null);
      setPreviewedCollision(null);
      setApplyError(null);
      setApplyResult(null);
      setPreviewError(null);
      setHostUnsupported(null);
      setDeselectedSlugs(new Set());

      if (next === "legacyFolder") {
        const folder = normalizeFolderInput(folderInput);
        void runPreview(makeLegacySource(folder), collision, {
          resetSelection: true,
          legacyFolderValue: folder,
        });
        return;
      }

      // Switching to Portable export tab.
      if (pickedBundle && !pickedBundle.readError && pickedBundle.files.length > 0) {
        void runPreview({ kind: "portableBundle", files: pickedBundle.files }, collision, {
          resetSelection: true,
        });
      } else if (pickedBundle?.readError) {
        setPreviewError(pickedBundle.readError);
      }
    },
    [applying, sourceMode, folderInput, collision, pickedBundle, runPreview],
  );

  const handleSourceTabKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight" && event.key !== "Home" && event.key !== "End") {
      return;
    }
    event.preventDefault();
    const target: SourceMode =
      event.key === "Home"
        ? "legacyFolder"
        : event.key === "End"
          ? "portableBundle"
          : sourceMode === "legacyFolder"
            ? "portableBundle"
            : "legacyFolder";
    handleSourceSwitch(target);
    (target === "legacyFolder" ? legacyTabRef.current : bundleTabRef.current)?.focus();
  };

  const handleFolderSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (applying) {
      return;
    }
    const folder = normalizeFolderInput(folderInput);
    setFolderInput(folder);
    void runPreview(makeLegacySource(folder), collision, {
      resetSelection: true,
      legacyFolderValue: folder,
    });
  };

  const ingestPickedFiles = useCallback(
    async (fileList: FileList | readonly File[]) => {
      if (applying || fileList.length === 0) {
        return;
      }
      // Snapshot immediately because clearing `<input>.value` empties live FileList objects.
      const picked = Array.from(fileList);
      // Cancel any in-flight file read and any in-flight preview.
      const activeReadSeq = ++readSeq.current;
      previewSeq.current += 1;
      setReadingFiles(true);
      setPreviewLoading(false);
      setPreview(null);
      setPreviewedSource(null);
      setPreviewedCollision(null);
      setPreviewError(null);
      setHostUnsupported(null);
      setApplyError(null);
      setApplyResult(null);
      setDeselectedSlugs(new Set());

      let read: Awaited<ReturnType<typeof readImportFiles>>;
      try {
        read = await readImportFiles(picked);
      } catch (err) {
        if (!mountedRef.current || activeReadSeq !== readSeq.current) {
          return;
        }
        setReadingFiles(false);
        setPreviewError(err instanceof Error ? err.message : String(err));
        return;
      }

      if (!mountedRef.current || activeReadSeq !== readSeq.current) {
        return;
      }
      setReadingFiles(false);

      const nextBundle: PickedBundleState = {
        sourceLabel: read.sourceLabel,
        files: read.files,
        localUnsupported: read.localUnsupported,
        localWarnings: read.warnings,
        readError: read.error ?? null,
      };
      setPickedBundle(nextBundle);

      if (read.error) {
        setPreviewError(read.error);
        return;
      }

      if (read.files.length === 0) {
        return;
      }

      await runPreview({ kind: "portableBundle", files: read.files }, collisionRef.current, {
        resetSelection: true,
      });
    },
    [applying, runPreview],
  );

  const handleFileInputChange = (event: ChangeEvent<HTMLInputElement>) => {
    const selected = event.currentTarget.files;
    if (selected && selected.length > 0) {
      void ingestPickedFiles(selected);
    }
    // Reset input value so re-picking the same file triggers onChange cleanly.
    event.currentTarget.value = "";
  };

  const handleDrop = (event: DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    setDragOver(false);
    if (applying) {
      return;
    }
    const dropped = event.dataTransfer?.files;
    if (dropped && dropped.length > 0) {
      void ingestPickedFiles(dropped);
    }
  };

  const handleCollisionChange = (next: SpecImportCollisionPolicy) => {
    if (applying || readingFiles || previewLoading || next === collision) {
      return;
    }
    collisionRef.current = next;
    setCollision(next);
    setPreviewedCollision(null);
    setApplyResult(null);
    setApplyError(null);

    if (sourceMode === "legacyFolder") {
      const folder = normalizeFolderInput(folderInput);
      void runPreview(makeLegacySource(folder), next, {
        resetSelection: folderDirty,
        legacyFolderValue: folder,
      });
      return;
    }

    if (pickedBundle && !pickedBundle.readError && pickedBundle.files.length > 0) {
      void runPreview({ kind: "portableBundle", files: pickedBundle.files }, next, {
        resetSelection: false,
      });
    }
  };

  const toggleSlug = (slug: string) => {
    setDeselectedSlugs((prev) => {
      const next = new Set(prev);
      if (next.has(slug)) {
        next.delete(slug);
      } else {
        next.add(slug);
      }
      return next;
    });
  };

  const selectAllImportable = () => {
    setDeselectedSlugs(new Set());
  };

  const selectNoneImportable = () => {
    setDeselectedSlugs(new Set(importableSlugs));
  };

  const collisionDisabled = applying || readingFiles || previewLoading || hostUnsupported !== null;

  const canApply =
    !applying &&
    !readingFiles &&
    !previewLoading &&
    hostUnsupported === null &&
    previewError === null &&
    !folderDirty &&
    applyResult === null &&
    preview !== null &&
    preview.valid &&
    previewedSource !== null &&
    previewedCollision !== null &&
    previewedCollision === collision &&
    selectedImportableSlugs.length > 0;

  const handleApply = async () => {
    if (!canApply || !previewedSource || !previewedCollision) {
      return;
    }
    setApplying(true);
    setApplyError(null);

    const answer = await ask(bridge, projectSlug, {
      call: "nativeSpecImportApply",
      source: previewedSource,
      collision: previewedCollision,
      slugs: selectedImportableSlugs,
    });

    if (!mountedRef.current) {
      return;
    }
    setApplying(false);

    if (answer.ok && answer.reply.reply === "nativeSpecImportApply") {
      const outcome = answer.reply.result;
      setApplyResult(outcome);
      onImported(outcome);
      return;
    }

    const why = !answer.ok ? answer.why : "The host returned an unexpected import result reply.";
    if (isUnsupportedImportHostError(why)) {
      setHostUnsupported(formatHostUnsupportedMessage(why));
    } else {
      setApplyError(why);
    }
  };

  const handleResetForAnother = () => {
    setApplyResult(null);
    setApplyError(null);
    if (sourceMode === "legacyFolder") {
      const folder = normalizeFolderInput(folderInput);
      void runPreview(makeLegacySource(folder), collision, {
        resetSelection: true,
        legacyFolderValue: folder,
      });
    } else if (pickedBundle && !pickedBundle.readError && pickedBundle.files.length > 0) {
      void runPreview({ kind: "portableBundle", files: pickedBundle.files }, collision, {
        resetSelection: true,
      });
    }
  };

  const importButtonLabel = applying
    ? "Importing…"
    : selectedImportableSlugs.length > 0
      ? `Import selected (${selectedImportableSlugs.length})`
      : "Import selected";

  return (
    <Dialog labelledBy={titleId} onClose={onClose} mayClose={() => !applying}>
      <div className="ns-import-modal">
        <header className="ns-import-header">
          <div className="ns-import-heading">
            <h2 id={titleId} className="ns-import-title">
              Import specs into {projectName}
            </h2>
            <p className="ns-import-subtitle">
              Review discovered specs and unsupported files before anything is written to the host.
            </p>
          </div>
          <button
            type="button"
            className="quiet-button"
            disabled={applying}
            onClick={onClose}
          >
            Close
          </button>
        </header>

        <div className="ns-import-body">
          {/* Permanent read-only & privacy guarantee notice */}
          <div className="ns-import-notice" role="note" aria-label="Import guarantees">
            <svg className="ns-import-notice-icon" viewBox="0 0 24 24" aria-hidden="true">
              <path d="M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0Z" />
              <path d="M12 16v-4" />
              <path d="M12 8h.01" />
            </svg>
            <div className="ns-import-notice-copy">
              <p>
                <strong>Read-only on disk:</strong> Original <code>.specs/</code> files on disk remain completely
                untouched.
              </p>
              <p>
                <strong>Specs only:</strong> Private Board tasks and CF4 Memory history are excluded by default.
              </p>
            </div>
          </div>

          {/* Source selector tabs */}
          <div className="ns-import-controls-bar">
            <div
              className="ns-source-tabs ns-import-source-tabs"
              role="tablist"
              aria-label="Import source"
              onKeyDown={handleSourceTabKeyDown}
            >
              <button
                ref={legacyTabRef}
                id={legacyTabId}
                type="button"
                role="tab"
                className="ns-source-tab"
                aria-selected={sourceMode === "legacyFolder"}
                tabIndex={sourceMode === "legacyFolder" ? 0 : -1}
                disabled={applying}
                onClick={() => handleSourceSwitch("legacyFolder")}
              >
                Legacy .specs/ folder
              </button>
              <button
                ref={bundleTabRef}
                id={bundleTabId}
                type="button"
                role="tab"
                className="ns-source-tab"
                aria-selected={sourceMode === "portableBundle"}
                tabIndex={sourceMode === "portableBundle" ? 0 : -1}
                disabled={applying}
                onClick={() => handleSourceSwitch("portableBundle")}
              >
                Portable export (.zip / .md)
              </button>
            </div>
          </div>

          {/* Active source panel */}
          {sourceMode === "legacyFolder" ? (
            <div
              className="ns-import-source-panel"
              role="tabpanel"
              aria-labelledby={legacyTabId}
            >
              <form className="ns-import-folder-form" onSubmit={handleFolderSubmit}>
                <label htmlFor={folderInputId} className="ns-import-field-label">
                  Relative folder path in project
                </label>
                <p id={folderHelpId} className="dialog-help">
                  Read directly from the host workspace without modifying any files on disk.
                </p>
                <div className="ns-import-folder-row">
                  <input
                    id={folderInputId}
                    type="text"
                    className="ns-import-text-input"
                    value={folderInput}
                    aria-describedby={folderHelpId}
                    placeholder=".specs"
                    spellCheck={false}
                    autoComplete="off"
                    disabled={applying}
                    onChange={(event) => {
                      setFolderInput(event.currentTarget.value);
                      setApplyResult(null);
                      setApplyError(null);
                    }}
                  />
                  <button
                    type="submit"
                    className="quiet-button"
                    disabled={previewLoading || applying}
                    aria-busy={previewLoading || undefined}
                  >
                    {previewLoading ? "Previewing…" : "Preview"}
                  </button>
                </div>
                {folderDirty ? (
                  <p className="ns-import-dirty-hint">
                    Folder path changed — click <strong>Preview</strong> to inspect <code>{normalizedFolder}</code>{" "}
                    before importing.
                  </p>
                ) : null}
              </form>
            </div>
          ) : (
            <div
              className="ns-import-source-panel"
              role="tabpanel"
              aria-labelledby={bundleTabId}
            >
              <div
                className="ns-import-dropzone"
                data-drag-over={dragOver ? "true" : undefined}
                onDragOver={(event) => {
                  event.preventDefault();
                  if (!applying) {
                    setDragOver(true);
                  }
                }}
                onDragLeave={() => setDragOver(false)}
                onDrop={handleDrop}
              >
                <div className="ns-import-dropzone-text">
                  <p className="ns-import-field-label">
                    Portable <code>.zip</code> archive or <code>.md</code> spec files
                  </p>
                  <p id={fileHelpId} className="dialog-help">
                    Parsed offline in this window (STORE &amp; DEFLATE ZIPs or multiple Markdown files, max 400
                    entries, 512 KiB/file, 16 MiB total).
                  </p>
                  {pickedBundle ? (
                    <p className="ns-import-picked-summary">
                      Selected: <strong>{pickedBundle.sourceLabel}</strong> · {pickedBundle.files.length}{" "}
                      {pickedBundle.files.length === 1 ? "file" : "files"} prepared
                      {pickedBundle.localUnsupported.length > 0
                        ? ` · ${pickedBundle.localUnsupported.length} flagged locally`
                        : ""}
                    </p>
                  ) : null}
                </div>
                <div className="ns-import-picker-actions">
                  <input
                    id={fileInputId}
                    type="file"
                    className="visually-hidden ns-import-file-input"
                    aria-describedby={fileHelpId}
                    accept=".zip,.md,text/markdown"
                    multiple
                    disabled={applying}
                    onChange={handleFileInputChange}
                  />
                  <label
                    htmlFor={fileInputId}
                    className="quiet-button ns-import-file-btn"
                    aria-disabled={applying || undefined}
                  >
                    {readingFiles ? "Reading files…" : pickedBundle ? "Choose different files…" : "Choose files…"}
                  </label>
                </div>
              </div>
            </div>
          )}

          {/* Collision policy toggle */}
          <fieldset className="ns-import-collision" disabled={collisionDisabled}>
            <legend>Existing spec slugs</legend>
            <div className="ns-import-collision-options">
              <label htmlFor={skipRadioId} className="ns-import-radio-card" data-checked={collision === "skipExisting" ? "true" : undefined}>
                <input
                  id={skipRadioId}
                  type="radio"
                  name="ns-import-collision"
                  value="skipExisting"
                  disabled={collisionDisabled}
                  checked={collision === "skipExisting"}
                  onChange={() => handleCollisionChange("skipExisting")}
                />
                <span className="ns-import-radio-copy">
                  <strong>Skip existing</strong>
                  <span>Keep current host specs untouched when slugs match.</span>
                </span>
              </label>
              <label htmlFor={overwriteRadioId} className="ns-import-radio-card" data-checked={collision === "overwriteExisting" ? "true" : undefined}>
                <input
                  id={overwriteRadioId}
                  type="radio"
                  name="ns-import-collision"
                  value="overwriteExisting"
                  disabled={collisionDisabled}
                  checked={collision === "overwriteExisting"}
                  onChange={() => handleCollisionChange("overwriteExisting")}
                />
                <span className="ns-import-radio-copy">
                  <strong>Overwrite existing</strong>
                  <span>Replace matching host specs with the imported version.</span>
                </span>
              </label>
            </div>
          </fieldset>

          {/* Host-unsupported refusal banner */}
          {hostUnsupported ? (
            <div className="ns-import-host-refusal" role="alert">
              <h3 className="ns-import-section-heading">Import is not available on this host</h3>
              <p>{hostUnsupported}</p>
            </div>
          ) : null}

          {/* General preview or apply errors */}
          {previewError ? <Problem>{previewError}</Problem> : null}
          {applyError ? <Problem>{applyError}</Problem> : null}

          {/* Outcome banner after explicit apply */}
          {applyResult ? (
            <section className="ns-import-result" role="status" aria-label="Import outcome">
              <h3 className="ns-import-result-title">Import complete</h3>
              <div className="ns-import-result-counts">
                <div className="ns-import-stat" data-tone="ok">
                  <span className="ns-import-stat-num">{applyResult.importedSlugs.length}</span>
                  <span className="ns-import-stat-label">Imported</span>
                </div>
                <div className="ns-import-stat" data-tone="overwrite">
                  <span className="ns-import-stat-num">{applyResult.overwrittenSlugs.length}</span>
                  <span className="ns-import-stat-label">Overwritten</span>
                </div>
                <div className="ns-import-stat" data-tone="muted">
                  <span className="ns-import-stat-num">{applyResult.skippedSlugs.length}</span>
                  <span className="ns-import-stat-label">Skipped</span>
                </div>
              </div>

              {applyResult.importedSlugs.length > 0 ? (
                <div className="ns-import-slug-group">
                  <span className="ns-import-slug-group-label">Imported:</span>
                  <div className="ns-import-slug-list">
                    {applyResult.importedSlugs.map((slug) => (
                      <span key={slug} className="ns-slug-chip">
                        {slug}
                      </span>
                    ))}
                  </div>
                </div>
              ) : null}

              {applyResult.overwrittenSlugs.length > 0 ? (
                <div className="ns-import-slug-group">
                  <span className="ns-import-slug-group-label">Overwritten:</span>
                  <div className="ns-import-slug-list">
                    {applyResult.overwrittenSlugs.map((slug) => (
                      <span key={slug} className="ns-slug-chip">
                        {slug}
                      </span>
                    ))}
                  </div>
                </div>
              ) : null}

              {applyResult.skippedSlugs.length > 0 ? (
                <div className="ns-import-slug-group">
                  <span className="ns-import-slug-group-label">Skipped:</span>
                  <div className="ns-import-slug-list">
                    {applyResult.skippedSlugs.map((slug) => (
                      <span key={slug} className="ns-slug-chip">
                        {slug}
                      </span>
                    ))}
                  </div>
                </div>
              ) : null}

              {mergedResultWarnings.length > 0 ? (
                <div className="ns-import-warnings-box">
                  <h4>Warnings ({mergedResultWarnings.length})</h4>
                  <ul>
                    {mergedResultWarnings.map((warning, idx) => (
                      <li key={idx}>{warning}</li>
                    ))}
                  </ul>
                </div>
              ) : null}

              {mergedResultUnsupported.length > 0 ? (
                <div className="ns-import-unsupported-box">
                  <h4>Unsupported or skipped files ({mergedResultUnsupported.length})</h4>
                  <ul>
                    {mergedResultUnsupported.map((file, idx) => (
                      <li key={`${file.path}-${idx}`}>
                        <code>{file.path}</code>
                        <span>{file.reason}</span>
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}
            </section>
          ) : null}

          {/* Loading state */}
          {!applyResult && (readingFiles || previewLoading) ? (
            <p className="ns-import-loading">
              {readingFiles ? "Reading selected files offline…" : "Previewing importable specs from host…"}
            </p>
          ) : null}

          {/* Local-only warnings/unsupported when portable upload yielded zero files to send */}
          {!applyResult &&
          !readingFiles &&
          !previewLoading &&
          !preview &&
          sourceMode === "portableBundle" &&
          pickedBundle &&
          !pickedBundle.readError ? (
            <div className="ns-import-preview-block">
              <p className="ns-import-empty-note">
                No importable Markdown specs were found in <strong>{pickedBundle.sourceLabel}</strong>.
              </p>
              {mergedPreviewWarnings.length > 0 ? (
                <div className="ns-import-warnings-box">
                  <h3>Warnings ({mergedPreviewWarnings.length})</h3>
                  <ul>
                    {mergedPreviewWarnings.map((warning, idx) => (
                      <li key={idx}>{warning}</li>
                    ))}
                  </ul>
                </div>
              ) : null}
              {mergedPreviewUnsupported.length > 0 ? (
                <div className="ns-import-unsupported-box" role="alert">
                  <h3>Unsupported or skipped files ({mergedPreviewUnsupported.length})</h3>
                  <p className="ns-import-unsupported-hint">
                    These files cannot be imported and are reported upfront with zero silent omissions:
                  </p>
                  <ul>
                    {mergedPreviewUnsupported.map((file, idx) => (
                      <li key={`${file.path}-${idx}`}>
                        <code>{file.path}</code>
                        <span>{file.reason}</span>
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}
            </div>
          ) : null}

          {/* Preview results */}
          {!applyResult && !readingFiles && !previewLoading && preview ? (
            <div className="ns-import-preview-block" data-stale={folderDirty ? "true" : undefined}>
              <div className="ns-import-preview-summary">
                <div className="ns-import-preview-summary-text">
                  <h3 className="ns-import-section-heading">Import preview</h3>
                  <span className="ns-import-meta-line">
                    Source: <code>{preview.sourceLabel}</code> · {preview.totalFilesScanned}{" "}
                    {preview.totalFilesScanned === 1 ? "file" : "files"} scanned · {preview.specs.length}{" "}
                    {preview.specs.length === 1 ? "spec" : "specs"} discovered
                    {preview.skippedPrivateHistory ? " · Private history excluded" : ""}
                  </span>
                </div>
                {importableSlugs.length > 0 ? (
                  <div className="ns-import-bulk-actions">
                    <button
                      type="button"
                      className="quiet-button ns-import-bulk-btn"
                      disabled={applying || selectedImportableSlugs.length === importableSlugs.length}
                      onClick={selectAllImportable}
                    >
                      Select all
                    </button>
                    <button
                      type="button"
                      className="quiet-button ns-import-bulk-btn"
                      disabled={applying || selectedImportableSlugs.length === 0}
                      onClick={selectNoneImportable}
                    >
                      Select none
                    </button>
                  </div>
                ) : null}
              </div>

              {!preview.valid ? (
                <div className="ns-import-invalid-banner" role="alert">
                  Preview validation failed. Resolve the warnings or unsupported items below before importing.
                </div>
              ) : null}

              {/* Upfront Unsupported Files section (merged host + local) */}
              {mergedPreviewUnsupported.length > 0 ? (
                <div className="ns-import-unsupported-box" role="alert">
                  <h3>Unsupported or skipped files ({mergedPreviewUnsupported.length})</h3>
                  <p className="ns-import-unsupported-hint">
                    These files will not be imported into Native Specs (nothing is silently dropped):
                  </p>
                  <ul>
                    {mergedPreviewUnsupported.map((file, idx) => (
                      <li key={`${file.path}-${idx}`}>
                        <code>{file.path}</code>
                        <span>{file.reason}</span>
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}

              {/* Top-level warnings (merged host + local) */}
              {mergedPreviewWarnings.length > 0 ? (
                <div className="ns-import-warnings-box">
                  <h3>Preview warnings ({mergedPreviewWarnings.length})</h3>
                  <ul>
                    {mergedPreviewWarnings.map((warning, idx) => (
                      <li key={idx}>{warning}</li>
                    ))}
                  </ul>
                </div>
              ) : null}

              {/* Discovered specs list */}
              {preview.specs.length === 0 ? (
                <p className="ns-import-empty-note">
                  No specs were discovered in <code>{preview.sourceLabel}</code>.
                </p>
              ) : (
                <div className="ns-import-spec-list">
                  {preview.specs.map((item) => {
                    const checkboxId = `${idPrefix}-spec-${item.slug}`;
                    const checked = item.willImport && !deselectedSlugs.has(item.slug);
                    const { action, label: actionLabel } = itemActionMeta(item, checked);

                    return (
                      <article
                        key={item.slug}
                        className="ns-import-spec-card"
                        data-spec-slug={item.slug}
                        data-action={action}
                        data-exists={item.alreadyExists ? "true" : "false"}
                      >
                        <div className="ns-import-spec-check">
                          <input
                            id={checkboxId}
                            type="checkbox"
                            checked={checked}
                            disabled={applying || !item.willImport}
                            aria-label={`Select ${item.slug}: ${item.title}`}
                            onChange={() => toggleSlug(item.slug)}
                          />
                        </div>
                        <div className="ns-import-spec-main">
                          <div className="ns-import-spec-top">
                            <label htmlFor={checkboxId} className="ns-import-spec-title">
                              {item.title}
                            </label>
                            <div className="ns-import-spec-badges">
                              <span
                                className="ns-import-existence-pill"
                                data-existence={item.alreadyExists ? "exists" : "new"}
                              >
                                {item.alreadyExists ? "Exists" : "New"}
                              </span>
                              <span className="ns-import-action-pill" data-action={action}>
                                {actionLabel}
                              </span>
                            </div>
                          </div>

                          <div className="ns-import-spec-meta">
                            <span className="ns-slug-chip">{item.slug}</span>
                            <span className="status-chip" data-status={item.status}>
                              {statusLabel(item.status)}
                            </span>
                            <span className="ns-priority" data-priority={item.priority}>
                              {priorityLabel(item.priority)}
                            </span>
                            <span className="ns-import-counts">
                              {item.criteriaCount} {item.criteriaCount === 1 ? "criterion" : "criteria"} ·{" "}
                              {item.milestonesCount} {item.milestonesCount === 1 ? "milestone" : "milestones"}
                            </span>
                            <span className="ns-import-source-path">{item.sourcePath}</span>
                          </div>

                          {item.objective.trim().length > 0 ? (
                            <p className="ns-import-spec-objective">{item.objective}</p>
                          ) : null}

                          {item.relatedFiles.length > 0 ? (
                            <div className="ns-import-related" aria-label={`Related files for ${item.slug}`}>
                              <span className="ns-import-related-label">Related files:</span>
                              {item.relatedFiles.map((relPath) => (
                                <span key={relPath} className="ns-import-related-pill">
                                  {relPath}
                                </span>
                              ))}
                            </div>
                          ) : null}

                          {item.warnings.length > 0 ? (
                            <ul className="ns-import-item-warnings" aria-label={`Warnings for ${item.slug}`}>
                              {item.warnings.map((warning, idx) => (
                                <li key={idx}>{warning}</li>
                              ))}
                            </ul>
                          ) : null}
                        </div>
                      </article>
                    );
                  })}
                </div>
              )}
            </div>
          ) : null}

          {/* Idle prompt when Portable export tab has no files picked yet */}
          {!applyResult &&
          !readingFiles &&
          !previewLoading &&
          !preview &&
          !previewError &&
          !hostUnsupported &&
          sourceMode === "portableBundle" &&
          !pickedBundle ? (
            <p className="ns-import-empty-note">
              Select a <code>.zip</code> archive or one or more <code>.md</code> spec files above to run a read-only
              preview.
            </p>
          ) : null}
        </div>

        <footer className="ns-import-footer">
          <span className="ns-import-footer-status">
            {applyResult
              ? `${applyResult.importedSlugs.length} imported · ${applyResult.overwrittenSlugs.length} overwritten · ${applyResult.skippedSlugs.length} skipped`
              : preview
                ? `${selectedImportableSlugs.length} of ${preview.specs.length} ${preview.specs.length === 1 ? "spec" : "specs"} ready to import`
                : "Preview required before importing"}
          </span>
          <div className="ns-import-footer-actions">
            {applyResult ? (
              <>
                <button type="button" className="quiet-button" onClick={handleResetForAnother}>
                  Import another
                </button>
                <button type="button" className="primary-button" onClick={onClose}>
                  Done
                </button>
              </>
            ) : (
              <>
                <button type="button" className="quiet-button" disabled={applying} onClick={onClose}>
                  Cancel
                </button>
                <button
                  type="button"
                  className="primary-button ns-import-apply-btn"
                  disabled={!canApply}
                  aria-busy={applying || undefined}
                  onClick={() => void handleApply()}
                >
                  {importButtonLabel}
                </button>
              </>
            )}
          </div>
        </footer>
      </div>
    </Dialog>
  );
}
