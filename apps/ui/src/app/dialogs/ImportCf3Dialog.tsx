import { useCallback, useEffect, useState } from "react";
import type { Cf3ImportedProject } from "../../bindings/Cf3ImportedProject";
import type { Cf3ProjectPreview } from "../../bindings/Cf3ProjectPreview";
import type { Cf3SkippedProject } from "../../bindings/Cf3SkippedProject";
import type { Bridge } from "../../host/bridge";
import { Dialog } from "../parts";
import { roleName } from "../projectForms";

/**
 * Self-contained dialog for importing ConsensFlow 3 projects and active teams into CF4 (`A2-19`).
 * Shown only when the connected host advertises the `"cf3-import"` capability (`#12`).
 * Reads a private temp copy of CF3's SQLite store (never touching `~/.consensflow/`) and imports
 * selected projects paused with zero terminals started.
 */
export function ImportCf3Dialog({
  bridge,
  onImported,
  onClose,
}: {
  bridge: Bridge;
  onImported: (imported: Cf3ImportedProject[], summary: string) => void;
  onClose: () => void;
}) {
  const [dbInput, setDbInput] = useState("");
  const [resolvedDb, setResolvedDb] = useState<string | null>(null);
  const [projects, setProjects] = useState<Cf3ProjectPreview[]>([]);
  const [selected, setSelected] = useState<Record<string, boolean>>({});
  const [loading, setLoading] = useState(true);
  const [importing, setImporting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<{ imported: Cf3ImportedProject[]; skipped: Cf3SkippedProject[] } | null>(null);

  const scan = useCallback(
    async (overridePath?: string) => {
      setLoading(true);
      setError(null);
      setResult(null);
      const trimmed = (overridePath ?? dbInput).trim();
      const response = await bridge.request(
        trimmed !== "" ? { op: "migrationPreviewCf3", db_path: trimmed } : { op: "migrationPreviewCf3" },
      );
      setLoading(false);
      if (response.kind === "migrationPreviewCf3") {
        setResolvedDb(response.db_path);
        if (!overridePath && dbInput === "") {
          setDbInput(response.db_path);
        }
        setProjects(response.projects);
        const initial: Record<string, boolean> = {};
        for (const p of response.projects) {
          initial[p.dir] = p.importable;
        }
        setSelected(initial);
      } else if (response.kind === "error") {
        setProjects([]);
        setSelected({});
        setError(response.message);
      } else {
        setError(`unexpected host reply: ${response.kind}`);
      }
    },
    [bridge, dbInput],
  );

  useEffect(() => {
    void scan("");
    // Run once on mount against the host's default `~/.consensflow/consensflow.db`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const chosenDirs = projects.filter((p) => p.importable && selected[p.dir]).map((p) => p.dir);

  const runImport = async () => {
    if (chosenDirs.length === 0 || importing) {
      return;
    }
    setImporting(true);
    setError(null);
    const trimmed = dbInput.trim();
    const response = await bridge.request(
      trimmed !== ""
        ? { op: "migrationImportCf3", db_path: trimmed, project_dirs: chosenDirs }
        : { op: "migrationImportCf3", project_dirs: chosenDirs },
    );
    setImporting(false);
    if (response.kind === "migrationImportCf3") {
      setResult({ imported: response.imported, skipped: response.skipped });
      const words = `Imported ${response.imported.length} project${response.imported.length === 1 ? "" : "s"} from CF3 (paused).`;
      onImported(response.imported, words);
    } else if (response.kind === "error") {
      setError(response.message);
    } else {
      setError(`unexpected host reply: ${response.kind}`);
    }
  };

  return (
    <Dialog kind="wide" labelledBy="import-cf3-title" onClose={onClose}>
      <div className="dialog-form import-cf3">
        <div className="dialog-head">
          <div>
            <h2 id="import-cf3-title">Import projects from ConsensFlow 3</h2>
            <p className="dialog-help">
              Reads a temporary copy of your CF3 database (never modifies <code>~/.consensflow/</code>). Selected
              projects and active teams are imported <strong>paused</strong> with no terminals started; historical tasks
              and messages stay in CF3.
            </p>
          </div>
          <button type="button" className="quiet-button" aria-label="Close import dialog" onClick={onClose}>
            ×
          </button>
        </div>

        <form
          className="import-cf3-path"
          onSubmit={(event) => {
            event.preventDefault();
            void scan(dbInput);
          }}
        >
          <label htmlFor="cf3-db-path" className="visually-hidden">
            ConsensFlow 3 database path
          </label>
          <input
            id="cf3-db-path"
            aria-label="ConsensFlow 3 database path"
            placeholder="~/.consensflow/consensflow.db"
            value={dbInput}
            onChange={(event) => setDbInput(event.target.value)}
          />
          <button type="submit" className="quiet-button" disabled={loading}>
            {loading ? "Scanning…" : "Scan"}
          </button>
        </form>

        {resolvedDb ? <p className="dialog-note">Source: {resolvedDb}</p> : null}

        {error ? (
          <p className="dialog-refusal" role="alert">
            {error}
          </p>
        ) : null}

        {result ? (
          <div className="import-cf3-result" role="status">
            <strong>
              Imported {result.imported.length} project{result.imported.length === 1 ? "" : "s"} (paused, zero terminals
              started).
            </strong>
            {result.imported.length > 0 ? (
              <ul>
                {result.imported.map((item) => (
                  <li key={item.slug}>
                    <strong>{item.name}</strong> ({item.membersImported} member
                    {item.membersImported === 1 ? "" : "s"}) — <code>{item.dir}</code>
                  </li>
                ))}
              </ul>
            ) : null}
            {result.skipped.length > 0 ? (
              <ul>
                {result.skipped.map((item) => (
                  <li key={`${item.cf3Id}-${item.dir}`}>
                    Skipped {item.name}: {item.reason}
                  </li>
                ))}
              </ul>
            ) : null}
          </div>
        ) : loading ? (
          <p className="dialog-note">Scanning ConsensFlow 3 database…</p>
        ) : projects.length === 0 && !error ? (
          <p className="dialog-note">No projects were found in this ConsensFlow 3 database.</p>
        ) : (
          <ul className="import-cf3-list">
            {projects.map((proj) => {
              const checked = proj.importable && Boolean(selected[proj.dir]);
              const badge = proj.alreadyExists
                ? { text: "Already in CF4", tone: "muted" }
                : !proj.dirExists
                  ? { text: "Folder missing", tone: "warn" }
                  : proj.importable
                    ? { text: "Ready", tone: "ok" }
                    : { text: "Needs coordinator", tone: "warn" };
              return (
                <li key={`${proj.cf3Id}-${proj.dir}`} className="import-cf3-card" data-importable={proj.importable ? "true" : "false"}>
                  <label className="import-cf3-head">
                    <input
                      type="checkbox"
                      checked={checked}
                      disabled={!proj.importable || importing}
                      onChange={(event) =>
                        setSelected((prev) => ({ ...prev, [proj.dir]: event.target.checked }))
                      }
                    />
                    <span className="import-cf3-name">{proj.name}</span>
                    <span className="import-cf3-badge" data-tone={badge.tone}>
                      {badge.text}
                    </span>
                  </label>
                  <div className="import-cf3-dir">{proj.dir}</div>
                  {proj.members.length > 0 ? (
                    <div className="import-cf3-members">
                      {proj.members.map((m) => (
                        <span key={m.name} className="import-cf3-chip">
                          @{m.name} · {roleName(m.role)}
                          {m.tier ? ` (${m.tier})` : ""}
                          {m.backupOf ? ` backup of @${m.backupOf}` : ""} · {m.harness}
                        </span>
                      ))}
                    </div>
                  ) : null}
                  {proj.warnings.length > 0 ? (
                    <ul className="import-cf3-warnings">
                      {proj.warnings.map((w, i) => (
                        <li key={i}>{w}</li>
                      ))}
                    </ul>
                  ) : null}
                </li>
              );
            })}
          </ul>
        )}

        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            {result ? "Done" : "Cancel"}
          </button>
          {!result ? (
            <button
              type="button"
              className="primary-button"
              disabled={loading || importing || chosenDirs.length === 0}
              onClick={() => void runImport()}
            >
              {importing
                ? "Importing…"
                : `Import selected (${chosenDirs.length})`}
            </button>
          ) : null}
        </div>
      </div>
    </Dialog>
  );
}
