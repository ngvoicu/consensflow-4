import { useCallback, useEffect, useState } from "react";
import type { FsEntry } from "../../bindings/FsEntry";
import type { FsRoot } from "../../bindings/FsRoot";
import type { Bridge } from "../../host/bridge";
import { Dialog } from "../parts";

/**
 * Remote host folder picker powered exclusively by host RPCs (`FsRoots`, `FsList`, `FsCheck`)
 * so choosing a project folder on a remote machine never opens the laptop's local OS picker (`RM-07`).
 */
export function FolderPickerDialog({
  bridge,
  initialPath,
  hostLabel,
  onPick,
  onClose,
}: {
  bridge: Bridge;
  initialPath?: string | undefined;
  hostLabel?: string | undefined;
  onPick: (path: string) => void;
  onClose: () => void;
}) {
  const [roots, setRoots] = useState<FsRoot[]>([]);
  const [currentPath, setCurrentPath] = useState(initialPath?.trim() || "~");
  const [inputPath, setInputPath] = useState(initialPath?.trim() || "~");
  const [parentPath, setParentPath] = useState<string | null>(null);
  const [entries, setEntries] = useState<FsEntry[]>([]);
  const [nextCursor, setNextCursor] = useState<number | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [checkNote, setCheckNote] = useState<string | null>(null);

  const loadDir = useCallback(
    async (path: string, cursor: number | null = null, append = false) => {
      setLoading(true);
      setError(null);
      setCheckNote(null);
      try {
        const res = await bridge.request({ op: "fsList", path, ...(cursor !== null ? { cursor } : {}), limit: 200 });
        if (res.kind !== "fsList") {
          setError(res.kind === "error" ? res.message : `unexpected response ${res.kind}`);
          return;
        }
        setCurrentPath(res.path);
        setInputPath(res.path);
        setParentPath(res.parent);
        setEntries((prev) => (append ? [...prev, ...res.entries] : res.entries));
        setNextCursor(res.next_cursor);
        if (res.error) {
          setError(res.error);
        }
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      } finally {
        setLoading(false);
      }
    },
    [bridge],
  );

  useEffect(() => {
    let active = true;
    void (async () => {
      try {
        const res = await bridge.request({ op: "fsRoots" });
        if (active && res.kind === "fsRoots") {
          setRoots(res.roots);
        }
      } catch {
        // Roots are convenience shortcuts; listing still works directly.
      }
      if (active) {
        await loadDir(initialPath?.trim() || "~");
      }
    })();
    return () => {
      active = false;
    };
  }, [bridge, initialPath, loadDir]);

  const confirm = async () => {
    const target = inputPath.trim() || currentPath;
    setLoading(true);
    setCheckNote(null);
    try {
      const res = await bridge.request({ op: "fsCheck", path: target });
      if (res.kind !== "fsCheck") {
        setCheckNote(res.kind === "error" ? res.message : `could not check ${target}`);
        return;
      }
      if (!res.exists || !res.is_dir) {
        setCheckNote(res.error ?? "That path is not an existing folder on this host.");
        return;
      }
      if (!res.readable) {
        setCheckNote("This host cannot read that folder.");
        return;
      }
      onPick(res.path);
      onClose();
    } catch (err) {
      setCheckNote(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  };

  const directories = entries.filter((entry) => entry.isDir);

  return (
    <Dialog labelledBy="folder-picker-title" onClose={onClose}>
      <div className="dialog-form folder-picker-dialog">
        <h2 id="folder-picker-title">Choose folder{hostLabel ? ` on ${hostLabel}` : ""}</h2>
        {roots.length > 0 ? (
          <div className="folder-picker-roots" aria-label="Host roots">
            {roots.map((root) => (
              <button key={root.path} type="button" className="quiet-button" onClick={() => void loadDir(root.path)}>
                {root.label}
              </button>
            ))}
          </div>
        ) : null}
        <form
          className="folder-pick"
          onSubmit={(event) => {
            event.preventDefault();
            void loadDir(inputPath.trim() || "~");
          }}
        >
          <input
            aria-label="Remote folder path"
            value={inputPath}
            onChange={(event) => setInputPath(event.target.value)}
            autoComplete="off"
            spellCheck={false}
          />
          <button type="submit" className="quiet-button" disabled={loading}>
            Go
          </button>
          {parentPath ? (
            <button type="button" className="quiet-button" disabled={loading} onClick={() => void loadDir(parentPath)}>
              Up
            </button>
          ) : null}
        </form>

        {error ? <p className="refusal" role="alert">{error}</p> : null}
        {checkNote ? <p className="refusal" role="alert">{checkNote}</p> : null}

        <ul className="folder-picker-list" aria-label="Folders on host">
          {directories.map((entry) => (
            <li key={entry.path}>
              <button type="button" className="folder-picker-entry" onClick={() => void loadDir(entry.path)}>
                {entry.name}
              </button>
            </li>
          ))}
          {!loading && directories.length === 0 ? <li className="folder-picker-empty">No subfolders here.</li> : null}
        </ul>

        {nextCursor !== null ? (
          <button type="button" className="quiet-button" disabled={loading} onClick={() => void loadDir(currentPath, nextCursor, true)}>
            Load more
          </button>
        ) : null}

        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Cancel
          </button>
          <button type="button" className="primary-button" disabled={loading || !(inputPath.trim() || currentPath)} onClick={() => void confirm()}>
            Use this folder
          </button>
        </div>
      </div>
    </Dialog>
  );
}
