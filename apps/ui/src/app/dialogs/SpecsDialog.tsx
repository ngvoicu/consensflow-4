import { useCallback, useEffect, useId, useMemo, useRef, useState, type KeyboardEvent } from "react";
import type { NativeSpecSummary } from "../../bindings/NativeSpecSummary";
import type { SpecsFileView } from "../../bindings/SpecsFileView";
import type { SpecsTreeView } from "../../bindings/SpecsTreeView";
import { ask, type Asked } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import "../../styles/specs.css";
import { SafeMarkdown } from "../markdown";
import { Dialog, Problem } from "../parts";
import { SpecDiagram } from "../specDiagrams";
import { saveExportBundle, type SaveExportFn } from "../specs/exportBundle";
import { NativeSpecsView } from "../specs/NativeSpecsView";
import type { ExportFeedback } from "../specs/SpecDetailPane";
import { SpecImportModal } from "../specs/SpecImportModal";
import {
  arrange,
  type ArrangedEntry,
  filesOf,
  firstFile,
  frontmatter,
  imageType,
  kindOf,
  linkTarget,
  measure,
  type ParsedRegistry,
  readRegistry,
  REGISTRY,
  type RegistryRow,
  rowFile,
} from "../specsFolder";

const STATUSES = new Set(["active", "paused", "completed", "archived"]);
const MAX_ROWS = 500;

type SpecsSource = "native" | "legacy";

function ancestorFolders(path: string): string[] {
  const parts = path.split("/");
  const parents: string[] = [];
  for (let i = 1; i < parts.length; i += 1) {
    parents.push(parts.slice(0, i).join("/"));
  }
  return parents;
}

function ProgressCell({ row }: { row: RegistryRow }) {
  if (row.total === null || row.done === null) {
    return (
      <span className="registry-progress">
        <span className="progress-words">{row.progress}</span>
      </span>
    );
  }
  const done = Math.min(row.done, row.total);
  const pct = row.total === 0 ? 0 : Math.round((done / row.total) * 100);
  return (
    <span className="registry-progress">
      <span className="progress-bar" role="progressbar" aria-valuemin={0} aria-valuemax={row.total} aria-valuenow={done}>
        <span className="progress-fill" style={{ width: `${pct}%` }} />
      </span>
      <span className="progress-words">
        {row.done}/{row.total}
      </span>
    </span>
  );
}

function RegistryView({
  registry,
  arranged,
  folder,
  files,
  onOpen,
}: {
  registry: ParsedRegistry;
  arranged: readonly ArrangedEntry[];
  folder: string;
  files: ReadonlySet<string>;
  onOpen: (path: string) => void;
}) {
  const shownRows = registry.rows.slice(0, MAX_ROWS);
  return (
    <section className="spec-registry">
      <h1 className="registry-heading">{registry.heading ?? "Spec Registry"}</h1>
      <div className="registry-row registry-head" aria-hidden="true">
        <span>Spec</span>
        <span>Status</span>
        <span>Priority</span>
        <span>Progress</span>
        <span>Updated</span>
      </div>
      <ol className="registry-rows" aria-label="Specs">
        {shownRows.map((row, idx) => {
          const opens = rowFile(row, arranged, folder, files);
          const normStatus = row.status.toLowerCase();
          return (
            <li key={`${row.id}-${idx}`}>
              <button
                type="button"
                className="registry-row"
                data-spec={row.id}
                disabled={opens === null}
                title={opens === null ? `${row.id} has no folder here` : `Open ${opens}`}
                onClick={() => {
                  if (opens !== null) {
                    onOpen(opens);
                  }
                }}
              >
                <span className="registry-title">
                  <strong>{row.title || row.id}</strong>
                  <small className={row.href === null ? undefined : "registry-link"}>{row.id}</small>
                </span>
                <span className="status-chip" data-status={STATUSES.has(normStatus) ? normStatus : "other"}>
                  {row.status || "—"}
                </span>
                <span className="registry-priority">{row.priority || "—"}</span>
                <ProgressCell row={row} />
                <span className="registry-updated">{row.updated || "—"}</span>
              </button>
            </li>
          );
        })}
      </ol>
      {registry.rows.length > MAX_ROWS ? (
        <p className="registry-more">
          The registry lists {registry.rows.length} specs: the first {MAX_ROWS} are shown here. Every spec&apos;s folder is in the tree.
        </p>
      ) : null}
    </section>
  );
}

/**
 * Project Specs viewer dialog:
 * - On hosts supporting Native Specs (`nativeSpecList`), defaults to the Owner Read-First Native Specs UI
 *   (`NS-03`) with Pause/Resume, derived Board/Memory links, offline Mermaid diagrams, explicit criteria
 *   acceptance, portable export, and a clean `Specs` | `Legacy .specs/` toggle whenever legacy `.specs/`
 *   files exist on disk (`m-4662` #5).
 * - On older hosts without Native Specs support (or legacy mock bridges), degrades transparently to the
 *   existing `.specs/` folder viewer so legacy workflows keep working untouched.
 */
export function SpecsDialog({
  bridge,
  projectSlug,
  projectName,
  archived = false,
  onChanged,
  onClose,
  saveExport,
}: {
  bridge: Bridge;
  projectSlug: string;
  projectName: string;
  archived?: boolean | undefined;
  onChanged?: (() => void) | undefined;
  onClose: () => void;
  saveExport?: SaveExportFn | undefined;
}) {
  const nativeTabId = useId();
  const legacyTabId = useId();
  const nativeTabRef = useRef<HTMLButtonElement>(null);
  const legacyTabRef = useRef<HTMLButtonElement>(null);

  // Native Specs state
  const [probing, setProbing] = useState(true);
  const [nativeSupported, setNativeSupported] = useState(false);
  const [source, setSource] = useState<SpecsSource>("native");
  const [nativeSpecs, setNativeSpecs] = useState<NativeSpecSummary[]>([]);
  const [nativeLoading, setNativeLoading] = useState(false);
  const [nativeProblem, setNativeProblem] = useState<string | null>(null);
  const [nativeRefreshNonce, setNativeRefreshNonce] = useState(0);
  const [exportingAll, setExportingAll] = useState(false);
  const [exportFeedback, setExportFeedback] = useState<ExportFeedback | null>(null);
  const [importOpen, setImportOpen] = useState(false);

  // Legacy `.specs/` viewer state
  const [tree, setTree] = useState<SpecsTreeView | null>(null);
  const [registryRows, setRegistryRows] = useState<RegistryRow[]>([]);
  const [treeLoading, setTreeLoading] = useState(true);
  const [treeProblem, setTreeProblem] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [file, setFile] = useState<SpecsFileView | null>(null);
  const [fileLoading, setFileLoading] = useState(false);
  const [fileProblem, setFileProblem] = useState<string | null>(null);
  const [rawMode, setRawMode] = useState(false);
  const [folds, setFolds] = useState<Record<string, boolean>>({});
  const legacyHydratedRef = useRef(false);
  const probeSeq = useRef(0);
  const fileSeq = useRef(0);
  const filePaneRef = useRef<HTMLElement>(null);

  const arranged = useMemo(() => (tree ? arrange(tree.entries, registryRows) : []), [tree, registryRows]);
  const allFiles = useMemo(() => new Set(filesOf(arranged)), [arranged]);
  const hasLegacyFiles = Boolean(tree?.exists && tree.entries.length > 0);
  const showingNative = nativeSupported && source === "native";

  const unfoldAncestors = useCallback((relPath: string) => {
    const parents = ancestorFolders(relPath);
    if (parents.length === 0) {
      return;
    }
    setFolds((was) => {
      let changed = false;
      const next = { ...was };
      for (const dir of parents) {
        if (next[dir] === false) {
          next[dir] = true;
          changed = true;
        }
      }
      return changed ? next : was;
    });
  }, []);

  const chooseFile = useCallback(
    async (relPath: string, preloaded: SpecsFileView | null = null) => {
      const seq = ++fileSeq.current;
      setSelected(relPath);
      setRawMode(false);
      setFileProblem(null);
      unfoldAncestors(relPath);
      if (preloaded) {
        setFileLoading(false);
        setFile(preloaded);
        if (filePaneRef.current) {
          filePaneRef.current.scrollTop = 0;
        }
        return;
      }
      setFileLoading(true);
      const answer = await ask(bridge, projectSlug, { call: "specsFile", path: relPath });
      if (seq !== fileSeq.current) {
        return;
      }
      setFileLoading(false);
      if (answer.ok && answer.reply.reply === "specsFile") {
        setFile(answer.reply.file);
        if (filePaneRef.current) {
          filePaneRef.current.scrollTop = 0;
        }
      } else if (!answer.ok) {
        setFile(null);
        setFileProblem(answer.why);
      }
    },
    [bridge, projectSlug, unfoldAncestors],
  );

  const hydrateLegacyTree = useCallback(
    async (treeAnswer: Asked, keepPath: string | null, seq: number, preloadFiles: boolean) => {
      if (!treeAnswer.ok) {
        setTreeLoading(false);
        setTree(null);
        setRegistryRows([]);
        setTreeProblem(treeAnswer.why);
        legacyHydratedRef.current = false;
        return;
      }
      if (treeAnswer.reply.reply !== "specsTree") {
        setTreeLoading(false);
        return;
      }
      const next = treeAnswer.reply.tree;
      if (!preloadFiles) {
        setTreeLoading(false);
        setTree(next);
        setTreeProblem(null);
        legacyHydratedRef.current = false;
        return;
      }
      const registryEntry = next.entries.find((entry) => entry.kind === "file" && entry.name.toLowerCase() === REGISTRY);
      let preloadedRegistry: SpecsFileView | null = null;
      if (registryEntry) {
        const regAnswer = await ask(bridge, projectSlug, { call: "specsFile", path: registryEntry.path });
        if (seq !== probeSeq.current) {
          return;
        }
        if (regAnswer.ok && regAnswer.reply.reply === "specsFile") {
          preloadedRegistry = regAnswer.reply.file;
        }
      }
      setTreeLoading(false);
      setTree(next);
      setTreeProblem(null);
      legacyHydratedRef.current = true;
      const parsedReg = preloadedRegistry ? readRegistry(preloadedRegistry.content) : null;
      const rows = parsedReg?.rows ?? [];
      setRegistryRows(rows);
      if (!next.exists || next.entries.length === 0) {
        setSelected(null);
        setFile(null);
        return;
      }
      const nextArranged = arrange(next.entries, rows);
      const nextFiles = new Set(filesOf(nextArranged));
      const target = keepPath !== null && nextFiles.has(keepPath) ? keepPath : firstFile(nextArranged);
      if (target) {
        const matchingRegistry = preloadedRegistry && target === preloadedRegistry.path ? preloadedRegistry : null;
        void chooseFile(target, matchingRegistry);
      } else {
        setSelected(null);
        setFile(null);
      }
    },
    [bridge, projectSlug, chooseFile],
  );

  const loadTree = useCallback(
    async (keepPath: string | null) => {
      const seq = ++probeSeq.current;
      setTreeLoading(true);
      setTreeProblem(null);
      const answer = await ask(bridge, projectSlug, { call: "specsTree" });
      if (seq !== probeSeq.current) {
        return;
      }
      await hydrateLegacyTree(answer, keepPath, seq, true);
    },
    [bridge, projectSlug, hydrateLegacyTree],
  );

  // Initial dual probe: check Native Specs AND legacy `.specs/` in parallel.
  useEffect(() => {
    const seq = ++probeSeq.current;
    setProbing(true);
    setNativeLoading(true);
    setTreeLoading(true);
    setNativeProblem(null);
    setTreeProblem(null);
    setExportFeedback(null);
    setImportOpen(false);
    legacyHydratedRef.current = false;

    void (async () => {
      const [nativeAns, treeAns] = await Promise.all([
        ask(bridge, projectSlug, { call: "nativeSpecList" }),
        ask(bridge, projectSlug, { call: "specsTree" }),
      ]);
      if (seq !== probeSeq.current) {
        return;
      }
      setNativeLoading(false);
      if (nativeAns.ok && nativeAns.reply.reply === "nativeSpecs") {
        setNativeSupported(true);
        setNativeSpecs(nativeAns.reply.specs);
        setSource("native");
        await hydrateLegacyTree(treeAns, null, seq, false);
      } else {
        setNativeSupported(false);
        setNativeSpecs([]);
        setSource("legacy");
        await hydrateLegacyTree(treeAns, null, seq, true);
      }
      if (seq === probeSeq.current) {
        setProbing(false);
      }
    })();

    return () => {
      probeSeq.current += 1;
      fileSeq.current += 1;
    };
  }, [bridge, projectSlug, hydrateLegacyTree]);

  useEffect(() => {
    if (archived) {
      setImportOpen(false);
    }
  }, [archived]);

  const switchSource = useCallback(
    (next: SpecsSource) => {
      setSource(next);
      if (next === "legacy" && !legacyHydratedRef.current) {
        void loadTree(selected);
      }
    },
    [loadTree, selected],
  );

  const handleTabKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight" && event.key !== "Home" && event.key !== "End") {
      return;
    }
    event.preventDefault();
    const target: SpecsSource =
      event.key === "Home"
        ? "native"
        : event.key === "End"
          ? "legacy"
          : source === "native"
            ? "legacy"
            : "native";
    switchSource(target);
    (target === "native" ? nativeTabRef.current : legacyTabRef.current)?.focus();
  };

  const refreshNative = useCallback(async () => {
    const seq = ++probeSeq.current;
    setNativeLoading(true);
    setNativeProblem(null);
    const [nativeAns, treeAns] = await Promise.all([
      ask(bridge, projectSlug, { call: "nativeSpecList" }),
      ask(bridge, projectSlug, { call: "specsTree" }),
    ]);
    if (seq !== probeSeq.current) {
      return;
    }
    setNativeLoading(false);
    if (nativeAns.ok && nativeAns.reply.reply === "nativeSpecs") {
      setNativeSpecs(nativeAns.reply.specs);
      setNativeRefreshNonce((n) => n + 1);
    } else if (!nativeAns.ok) {
      setNativeProblem(nativeAns.why);
    } else {
      setNativeProblem("The host returned an unexpected specs list reply.");
    }
    if (treeAns.ok && treeAns.reply.reply === "specsTree") {
      setTree(treeAns.reply.tree);
    }
  }, [bridge, projectSlug]);

  const handleExportAll = useCallback(async () => {
    if (exportingAll || nativeSpecs.length === 0) {
      return;
    }
    setExportingAll(true);
    setExportFeedback(null);
    const answer = await ask(bridge, projectSlug, { call: "nativeSpecExport" });
    if (!answer.ok || answer.reply.reply !== "nativeSpecExport") {
      setExportingAll(false);
      setExportFeedback({
        tone: "error",
        message: `Export failed: ${!answer.ok ? answer.why : "unexpected host reply."}`,
        warnings: [],
      });
      return;
    }
    const bundle = answer.reply.bundle;
    const warnings = bundle.warnings ?? [];
    const saved = await saveExportBundle(bundle, saveExport ? { saveExport } : undefined);
    setExportingAll(false);
    if (!saved.ok) {
      setExportFeedback({
        tone: saved.cancelled ? "info" : "error",
        message: saved.cancelled
          ? "Export cancelled."
          : `Export failed: ${saved.error ?? "could not save file."}`,
        warnings,
      });
      return;
    }
    setExportFeedback({
      tone: "ok",
      message: `Exported ${bundle.specCount} ${bundle.specCount === 1 ? "spec" : "specs"} to ${saved.filename}.`,
      warnings,
    });
  }, [exportingAll, nativeSpecs.length, bridge, projectSlug, saveExport]);

  const renderTree = (entries: readonly ArrangedEntry[]) => (
    <ul className="tree-level">
      {entries.map((entry) => {
        if (entry.kind === "dir") {
          const isOpen = folds[entry.path] ?? entry.open;
          return (
            <li key={entry.path}>
              <details
                className="tree-folder"
                data-path={entry.path}
                open={isOpen}
                onToggle={(event) => {
                  const openNow = event.currentTarget.open;
                  setFolds((was) => (was[entry.path] === openNow ? was : { ...was, [entry.path]: openNow }));
                }}
              >
                <summary title={entry.path}>{entry.label}</summary>
                {entry.entries.length > 0 ? renderTree(entry.entries) : null}
              </details>
            </li>
          );
        }
        const isSelected = selected === entry.path;
        return (
          <li key={entry.path}>
            <button
              type="button"
              className="tree-file"
              data-path={entry.path}
              data-selected={isSelected ? "true" : undefined}
              aria-current={isSelected ? "true" : undefined}
              title={entry.path}
              onClick={() => void chooseFile(entry.path)}
            >
              {entry.label}
            </button>
          </li>
        );
      })}
    </ul>
  );

  const fileKind = file ? kindOf(file.path) : null;
  const parsedRegistry = useMemo(
    () => (file && fileKind === "registry" ? readRegistry(file.content) : null),
    [file, fileKind],
  );
  const parsedFrontmatter = useMemo(
    () => (file && (fileKind === "markdown" || (fileKind === "registry" && !parsedRegistry)) ? frontmatter(file.content) : null),
    [file, fileKind, parsedRegistry],
  );
  const resolveRelativeLink = useCallback(
    (href: string) => {
      if (!file || !tree) {
        return null;
      }
      const target = linkTarget(file.path, href, tree.folder, allFiles);
      return target === null ? null : () => void chooseFile(target);
    },
    [file, tree, allFiles, chooseFile],
  );

  const hasImage = Boolean(file?.imageBase64);
  const isSvgWithSource = hasImage && file?.imageMime === "image/svg+xml" && Boolean(file.content);
  const canToggleSource =
    file !== null &&
    (fileKind === "registry" ||
      fileKind === "markdown" ||
      (file.isHtml && !file.truncated) ||
      isSvgWithSource);

  return (
    <>
    <Dialog kind="specs" labelledBy="specs-viewer-title" onClose={onClose}>
      <div className="specs-viewer">
        <header className="specs-head">
          <div className="specs-viewer-title-group">
            <h2 className="specs-title" id="specs-viewer-title">
              Project specs of {projectName}
            </h2>
            {nativeSupported && hasLegacyFiles ? (
              <div
                className="ns-source-tabs"
                role="tablist"
                aria-label="Specs source"
                onKeyDown={handleTabKeyDown}
              >
                <button
                  ref={nativeTabRef}
                  id={nativeTabId}
                  type="button"
                  role="tab"
                  className="ns-source-tab"
                  aria-selected={source === "native"}
                  tabIndex={source === "native" ? 0 : -1}
                  onClick={() => switchSource("native")}
                >
                  Specs
                </button>
                <button
                  ref={legacyTabRef}
                  id={legacyTabId}
                  type="button"
                  role="tab"
                  className="ns-source-tab"
                  aria-selected={source === "legacy"}
                  tabIndex={source === "legacy" ? 0 : -1}
                  onClick={() => switchSource("legacy")}
                >
                  Legacy .specs/
                </button>
              </div>
            ) : null}
            {!showingNative && tree ? <span className="specs-folder">{tree.folder}</span> : null}
            {!showingNative && tree ? (
              <span className="specs-status-badge">Read-only</span>
            ) : null}
          </div>
          <div className="specs-viewer-actions">
            {showingNative ? (
              <>
                {!archived ? (
                  <button
                    type="button"
                    className="quiet-button ns-import-trigger"
                    disabled={nativeLoading}
                    onClick={() => setImportOpen(true)}
                  >
                    Import specs…
                  </button>
                ) : null}
                {nativeSpecs.length > 0 ? (
                  <button
                    type="button"
                    className="quiet-button"
                    disabled={exportingAll || nativeLoading}
                    aria-busy={exportingAll || undefined}
                    onClick={() => void handleExportAll()}
                  >
                    {exportingAll ? "Exporting…" : "Export all"}
                  </button>
                ) : null}
                <button
                  type="button"
                  className="quiet-button"
                  disabled={nativeLoading}
                  onClick={() => void refreshNative()}
                >
                  Refresh
                </button>
                <button type="button" className="quiet-button" onClick={onClose}>
                  Close
                </button>
              </>
            ) : (
              <>
                {nativeSupported && !archived ? (
                  <button
                    type="button"
                    className="quiet-button ns-import-trigger"
                    disabled={nativeLoading}
                    onClick={() => setImportOpen(true)}
                  >
                    Import specs…
                  </button>
                ) : null}
                <button type="button" className="quiet-button" disabled={treeLoading} onClick={() => void loadTree(selected)}>
                  Refresh
                </button>
                <button type="button" className="quiet-button" onClick={onClose}>
                  Close
                </button>
              </>
            )}
          </div>
        </header>

        {probing ? (
          <p className="specs-empty">Loading specs…</p>
        ) : showingNative ? (
          <div
            role={hasLegacyFiles ? "tabpanel" : undefined}
            aria-labelledby={hasLegacyFiles ? nativeTabId : undefined}
            className="ns-panel"
          >
            <NativeSpecsView
              bridge={bridge}
              projectSlug={projectSlug}
              archived={archived}
              specs={nativeSpecs}
              loading={nativeLoading}
              problem={nativeProblem}
              refreshNonce={nativeRefreshNonce}
              hasLegacySpecs={hasLegacyFiles}
              exportFeedback={exportFeedback}
              exportingAll={exportingAll}
              onExportFeedback={setExportFeedback}
              onSwitchToLegacy={() => switchSource("legacy")}
              onSpecsUpdated={setNativeSpecs}
              onChanged={onChanged}
              saveExport={saveExport}
            />
          </div>
        ) : (
          <>
            {tree?.truncated ? <p className="specs-cut">Listing truncated at 400 entries.</p> : null}

            {treeProblem ? (
              <div className="specs-empty">
                <Problem>{treeProblem}</Problem>
              </div>
            ) : treeLoading && !tree ? (
              <p className="specs-empty">Reading the specs folder…</p>
            ) : tree && (!tree.exists || arranged.length === 0) ? (
              <div className="specs-empty">
                <p className="specs-note">
                  {tree.exists
                    ? `The legacy ${tree.folder} folder holds no files.`
                    : `No legacy ${tree.folder} folder found in this project's folder.`}
                </p>
                <p className="dialog-help">
                  {nativeSupported
                    ? archived
                      ? "Native Specs are always available on every project with no setup required."
                      : "Native Specs are always available on every project with no setup required. Ask your Chief or a Lead to create one, or use Import specs… to bring in existing specs."
                    : "Native Specs are always available with no setup required on hosts that support them. Update this host to browse Native Specs and use Import specs… directly."}
                </p>
              </div>
            ) : tree ? (
              <div
                className="specs-body"
                role={nativeSupported && hasLegacyFiles ? "tabpanel" : undefined}
                aria-labelledby={nativeSupported && hasLegacyFiles ? legacyTabId : undefined}
              >
                <nav className="specs-tree" aria-label="Spec files">
                  {renderTree(arranged)}
                </nav>
                <section
                  ref={filePaneRef}
                  className={file?.isHtml && !rawMode && !file.truncated ? "specs-file specs-file-html" : "specs-file"}
                  aria-label="Spec content"
                >
                  {fileLoading ? (
                    <p className="specs-note">Reading {selected}…</p>
                  ) : fileProblem ? (
                    <Problem>{fileProblem}</Problem>
                  ) : file ? (
                    <>
                      <div className="specs-caption-bar">
                        <p className="specs-caption">
                          <span className="specs-path">{file.path}</span> · {measure(file.size)}
                        </p>
                        {file.truncated ? <span className="specs-pill">Truncated to 512 KB</span> : null}
                        {canToggleSource ? (
                          <button type="button" className="quiet-button specs-mode-btn" onClick={() => setRawMode((was) => !was)}>
                            {rawMode ? "Rendered" : "Source"}
                          </button>
                        ) : null}
                      </div>
                      {hasImage && !rawMode ? (
                        <img
                          className="specs-image"
                          alt={file.path}
                          src={`data:${file.imageMime ?? imageType(file.path)};base64,${file.imageBase64}`}
                        />
                      ) : file.isHtml && !rawMode && !file.truncated ? (
                        <iframe
                          className="specs-html-frame"
                          sandbox="allow-scripts"
                          title={`${file.folder}/${file.path}`}
                          srcDoc={file.renderedHtml ?? file.content}
                        />
                      ) : fileKind === "registry" && parsedRegistry && !rawMode ? (
                        <RegistryView
                          registry={parsedRegistry}
                          arranged={arranged}
                          folder={tree.folder}
                          files={allFiles}
                          onOpen={(path) => void chooseFile(path)}
                        />
                      ) : (fileKind === "markdown" || fileKind === "registry") && !rawMode ? (
                        (() => {
                          let mermaidIndex = 0;
                          return (
                            <article key={file.path} className="spec-markdown">
                              {parsedFrontmatter && parsedFrontmatter.fields.length > 0 ? (
                                <dl className="spec-fields">
                                  {parsedFrontmatter.fields.map(([key, value], idx) => (
                                    <div key={`${key}-${idx}`}>
                                      <dt>{key}</dt>
                                      <dd>{value}</dd>
                                    </div>
                                  ))}
                                </dl>
                              ) : null}
                              <SafeMarkdown
                                text={parsedFrontmatter ? parsedFrontmatter.body : file.content}
                                headingLevels="document"
                                resolveLink={resolveRelativeLink}
                                renderFence={(lang, code) =>
                                  lang.toLowerCase() === "mermaid" ? (
                                    <SpecDiagram code={code} index={mermaidIndex++} />
                                  ) : null
                                }
                              />
                            </article>
                          );
                        })()
                      ) : (
                        <pre className="specs-plain">
                          <code>{file.content}</code>
                        </pre>
                      )}
                    </>
                  ) : (
                    <p className="specs-note">Choose a file on the left to view it.</p>
                  )}
                </section>
              </div>
            ) : null}
          </>
        )}
      </div>
    </Dialog>
    {importOpen && nativeSupported && !archived ? (
      <SpecImportModal
        bridge={bridge}
        projectSlug={projectSlug}
        projectName={projectName}
        defaultFolder={tree?.folder || ".specs"}
        onImported={() => {
          setSource("native");
          void refreshNative();
          onChanged?.();
        }}
        onClose={() => setImportOpen(false)}
      />
    ) : null}
    </>
  );
}
