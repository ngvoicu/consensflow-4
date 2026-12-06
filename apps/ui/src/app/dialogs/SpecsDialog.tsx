import { useCallback, useEffect, useState } from "react";
import type { SpecEntry } from "../../bindings/SpecEntry";
import type { SpecsFileView } from "../../bindings/SpecsFileView";
import type { SpecsTreeView } from "../../bindings/SpecsTreeView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { SafeMarkdown } from "../markdown";
import { Dialog, Icon, ICONS, Problem } from "../parts";

function formatBytes(bytes: number | null): string {
  if (bytes === null) return "";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function firstPreferredFile(entries: readonly SpecEntry[]): string | null {
  const registry = entries.find((e) => e.kind === "file" && e.name.toLowerCase() === "registry.md");
  if (registry) return registry.path;
  for (const entry of entries) {
    if (entry.kind === "dir" && entry.name !== "assets") {
      const spec = entry.entries.find((c) => c.kind === "file" && (c.name === "SPEC.html" || c.name === "SPEC.md"));
      if (spec) return spec.path;
    }
  }
  const walk = (list: readonly SpecEntry[]): string | null => {
    for (const entry of list) {
      if (entry.kind === "file") return entry.path;
      const nested = walk(entry.entries);
      if (nested) return nested;
    }
    return null;
  };
  return walk(entries);
}

/**
 * Project Specs viewer dialog: reads the project's effective specs folder on the active host
 * (works identically over local and remote SSH connections), rendering Markdown with safe
 * clickable links and Specmint HTML pages inside a sandboxed offline iframe.
 */
export function SpecsDialog({
  bridge,
  projectSlug,
  projectName,
  onOpenProjectSettings,
  onOpenAppDefaults,
  onClose,
}: {
  bridge: Bridge;
  projectSlug: string;
  projectName: string;
  onOpenProjectSettings: () => void;
  onOpenAppDefaults: () => void;
  onClose: () => void;
}) {
  const [tree, setTree] = useState<SpecsTreeView | null>(null);
  const [treeLoading, setTreeLoading] = useState(true);
  const [treeProblem, setTreeProblem] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [file, setFile] = useState<SpecsFileView | null>(null);
  const [fileLoading, setFileLoading] = useState(false);
  const [fileProblem, setFileProblem] = useState<string | null>(null);
  const [rawMode, setRawMode] = useState(false);
  const [collapsedDirs, setCollapsedDirs] = useState<Set<string>>(() => new Set(["assets"]));

  const loadFile = useCallback(
    async (relPath: string) => {
      setSelected(relPath);
      setFileLoading(true);
      setFileProblem(null);
      setRawMode(false);
      const answer = await ask(bridge, projectSlug, { call: "specsFile", path: relPath });
      setFileLoading(false);
      if (answer.ok && answer.reply.reply === "specsFile") {
        setFile(answer.reply.file);
      } else if (!answer.ok) {
        setFile(null);
        setFileProblem(answer.why);
      }
    },
    [bridge, projectSlug],
  );

  const loadTree = useCallback(
    async (keepPath: string | null) => {
      setTreeLoading(true);
      setTreeProblem(null);
      const answer = await ask(bridge, projectSlug, { call: "specsTree" });
      setTreeLoading(false);
      if (!answer.ok) {
        setTree(null);
        setTreeProblem(answer.why);
        return;
      }
      if (answer.reply.reply !== "specsTree") {
        return;
      }
      const next = answer.reply.tree;
      setTree(next);
      if (!next.exists || next.entries.length === 0) {
        setSelected(null);
        setFile(null);
        return;
      }
      const target = keepPath ?? firstPreferredFile(next.entries);
      if (target) {
        void loadFile(target);
      }
    },
    [bridge, projectSlug, loadFile],
  );

  useEffect(() => {
    void loadTree(null);
  }, [loadTree]);

  const toggleDir = (path: string) => {
    setCollapsedDirs((was) => {
      const next = new Set(was);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
  };

  const renderTree = (entries: readonly SpecEntry[], depth = 0) => (
    <ul className="specs-tree-list" data-depth={depth}>
      {entries.map((entry) => {
        if (entry.kind === "dir") {
          const isOpen = !collapsedDirs.has(entry.path);
          return (
            <li key={entry.path} className="specs-tree-dir" data-open={String(isOpen)}>
              <button type="button" className="specs-tree-btn" aria-expanded={isOpen} onClick={() => toggleDir(entry.path)}>
                <Icon paths={ICONS.fold} />
                <span className="specs-tree-name">{entry.name}/</span>
              </button>
              {isOpen && entry.entries.length > 0 ? renderTree(entry.entries, depth + 1) : null}
            </li>
          );
        }
        const isSelected = selected === entry.path;
        return (
          <li key={entry.path} className="specs-tree-file">
            <button
              type="button"
              className="specs-tree-btn"
              data-selected={isSelected ? "true" : undefined}
              onClick={() => void loadFile(entry.path)}
            >
              <span className="specs-tree-name">{entry.name}</span>
              <span className="specs-tree-size">{formatBytes(entry.size)}</span>
            </button>
          </li>
        );
      })}
    </ul>
  );

  const isMarkdown = file !== null && /\.(md|markdown)$/i.test(file.path);
  const canToggleRendered = file !== null && (isMarkdown || (file.isHtml && !file.truncated));

  return (
    <Dialog kind="history" labelledBy="specs-viewer-title" onClose={onClose}>
      <div className="specs-viewer">
        <header className="specs-viewer-head">
          <div className="specs-viewer-title-group">
            <h2 id="specs-viewer-title">Specs — {projectName}</h2>
            {tree ? (
              <span className="specs-status-badge" data-on={tree.effective.on ? "true" : "false"}>
                {tree.effective.on ? `On · ${tree.effective.variant}` : "Off"} · {tree.folder}
              </span>
            ) : null}
          </div>
          <div className="specs-viewer-actions">
            <button type="button" className="quiet-button" disabled={treeLoading} onClick={() => void loadTree(selected)}>
              Refresh
            </button>
            <button type="button" className="quiet-button" onClick={onOpenProjectSettings}>
              Project specs…
            </button>
            <button type="button" className="quiet-button" onClick={onOpenAppDefaults}>
              App defaults…
            </button>
            <button type="button" className="quiet-button" onClick={onClose}>
              Close
            </button>
          </div>
        </header>

        {treeProblem ? (
          <div className="specs-empty">
            <Problem>{treeProblem}</Problem>
          </div>
        ) : treeLoading && !tree ? (
          <p className="specs-empty">Reading specs folder…</p>
        ) : tree && (!tree.exists || tree.entries.length === 0) ? (
          <div className="specs-empty">
            <p>
              No specs found in <code>{tree.folder}</code> yet.
            </p>
            <p className="dialog-help">
              {tree.effective.on
                ? `Specmint (${tree.effective.variant}) is enabled for this project. Ask your Chief to "forge a spec for <feature>" to create your first phased plan.`
                : "Specmint is currently off for this project. Turn it on in Project specs or App defaults, then ask your Chief to forge a spec."}
            </p>
          </div>
        ) : tree ? (
          <div className="specs-split">
            <nav className="specs-tree" aria-label="Spec files">
              {renderTree(tree.entries)}
              {tree.truncated ? <p className="specs-truncated">Listing truncated at 400 entries.</p> : null}
            </nav>
            <section className="specs-pane" aria-label="Spec content">
              {fileLoading ? (
                <p className="specs-empty">Reading {selected}…</p>
              ) : fileProblem ? (
                <div className="specs-empty">
                  <Problem>{fileProblem}</Problem>
                </div>
              ) : file ? (
                <>
                  <div className="specs-pane-bar">
                    <code className="specs-pane-path">
                      {file.folder}/{file.path}
                    </code>
                    <span className="specs-tree-size">{formatBytes(file.size)}</span>
                    {file.truncated ? <span className="specs-pill">Truncated to 512 KB</span> : null}
                    {canToggleRendered ? (
                      <button type="button" className="quiet-button specs-mode-btn" onClick={() => setRawMode((was) => !was)}>
                        {rawMode ? "Rendered" : "Source"}
                      </button>
                    ) : null}
                  </div>
                  {file.isHtml && !rawMode && !file.truncated ? (
                    <iframe
                      className="specs-html-frame"
                      sandbox="allow-scripts"
                      title={`${file.folder}/${file.path}`}
                      srcDoc={file.renderedHtml ?? file.content}
                    />
                  ) : isMarkdown && !rawMode ? (
                    <div className="specs-md-body">
                      <SafeMarkdown text={file.content} />
                    </div>
                  ) : (
                    <pre className="specs-source">{file.content}</pre>
                  )}
                </>
              ) : (
                <p className="specs-empty">Choose a file on the left to view it.</p>
              )}
            </section>
          </div>
        ) : null}
      </div>
    </Dialog>
  );
}
