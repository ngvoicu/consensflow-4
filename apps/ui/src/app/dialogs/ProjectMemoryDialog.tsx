import { useEffect, useId, useRef, useState } from "react";
import type { MemoryKind } from "../../bindings/MemoryKind";
import type { MemoryRecordView } from "../../bindings/MemoryRecordView";
import type { MemoryTopic } from "../../bindings/MemoryTopic";
import type { ProjectView } from "../../bindings/ProjectView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { formatUtcTime } from "../boardMessages";
import { Dialog } from "../parts";
import { originThreadLabel } from "../projectForms";
import {
  MEMORY_BASIS_LABELS,
  MEMORY_KIND_LABELS,
  MEMORY_KINDS,
  MEMORY_LIMITATION_LABELS,
  MEMORY_TOPIC_LABELS,
  MEMORY_TOPICS,
  MemoryChips,
  type MemoryFilters,
  type MemoryRetirement,
  memoryActor,
  memoryNarrowed,
  NO_MEMORY_FILTERS,
  retirementsOf,
  useMemorySearch,
} from "../projectMemory";
import { MemorySaveForm } from "./MemorySaveForm";

/** How long the search waits after the last key before it asks the board. Enter asks at once. */
const SEARCH_DEBOUNCE_MS = 250;

const entriesWord = (count: number) => (count === 1 ? "1 entry" : `${count} entries`);

/** " by …" where it is known who: an entry's author, or who withdrew it. */
const byWhom = (name: string | undefined, role: string | undefined) => (name && role ? ` by ${memoryActor(name, role)}` : "");

/** Why an entry is no longer current, as its pill says it, and in full when pointed at. */
function retirementWords(record: MemoryRecordView, reason: MemoryRetirement): { label: string; title: string } {
  switch (reason) {
    case "withdrawn":
      return {
        label: "Withdrawn",
        title: `Withdrawn${byWhom(record.withdrawnByName, record.withdrawnByRole)}, ${formatUtcTime(record.withdrawnAtMs ?? Number.NaN)} UTC`,
      };
    case "superseded":
      return {
        label: `Superseded by ${record.supersededBy}`,
        title: `${record.supersededBy}${byWhom(record.supersededByAuthor, record.supersededByRole)} takes its place`,
      };
    case "cancelled":
      return { label: "Source task cancelled", title: `${record.sourceTaskId ?? "Its task"} was cancelled after this was saved` };
  }
}

/**
 * One memory entry: what it is, what it says, and who saved it on what grounds. A current one
 * may be withdrawn where the project lets its memory change (`onWithdraw`), after a second
 * press asked for in its own row.
 */
function MemoryEntry({
  record,
  origin,
  onWithdraw,
}: {
  record: MemoryRecordView;
  /** The thread it came from, where that is another. */
  origin: string | undefined;
  /** Withdraws this entry and says why it could not; absent where it may not be withdrawn. */
  onWithdraw?: ((handle: string) => Promise<string | null>) | undefined;
}) {
  const retired = retirementsOf(record);
  const mayWithdraw = onWithdraw !== undefined && retired.length === 0;
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const toggle = useRef<HTMLButtonElement>(null);
  const confirmId = useId();
  const saved = new Date(record.createdAtMs);

  const withdraw = async () => {
    setBusy(true);
    setProblem(null);
    const why = (await onWithdraw?.(record.handle)) ?? null;
    // Withdrawn: the list read anew drops this entry, or shows it with nothing left to press.
    if (why !== null) {
      setProblem(why);
      setBusy(false);
    }
  };

  return (
    <li className="memory-entry" data-handle={record.handle} data-status={retired[0] ?? "current"}>
      <div className="memory-entry-head">
        <span className="memory-entry-handle">{record.handle}</span>
        <MemoryChips entry={record} />
        {retired.map((reason) => {
          const words = retirementWords(record, reason);
          return (
            <span key={reason} className="memory-entry-retired" data-reason={reason} title={words.title}>
              {words.label}
            </span>
          );
        })}
        {mayWithdraw ? (
          <button
            type="button"
            className="quiet-button memory-entry-withdraw"
            aria-label={`Withdraw ${record.handle}`}
            aria-expanded={confirming}
            aria-controls={confirmId}
            disabled={busy}
            onClick={() => setConfirming((was) => !was)}
            ref={toggle}
          >
            Withdraw
          </button>
        ) : null}
      </div>
      {record.summary ? (
        <p className="memory-entry-summary">{record.summary}</p>
      ) : (
        <p className="memory-entry-summary" data-empty="true">
          No summary: saved as its kind, topic and outcome alone.
        </p>
      )}
      <p className="memory-entry-meta">
        <span>{memoryActor(record.author, record.authorRole)}</span>
        <span>{MEMORY_BASIS_LABELS[record.basis]}</span>
        {record.limitation !== "none_stated" ? <span>{MEMORY_LIMITATION_LABELS[record.limitation].toLowerCase()}</span> : null}
        {origin ? <span>from {origin}</span> : null}
        {record.supersedes ? <span>supersedes {record.supersedes}</span> : null}
        {record.sourceTaskId ? <span>{record.sourceTaskId}</span> : record.sourceRemoved ? <span>its task was deleted</span> : null}
        <time dateTime={Number.isFinite(saved.getTime()) ? saved.toISOString() : undefined} title={`Saved ${formatUtcTime(record.createdAtMs)} UTC`}>
          {formatUtcTime(record.createdAtMs)}
        </time>
      </p>
      {mayWithdraw && confirming ? (
        <div className="memory-entry-confirm" id={confirmId} role="group" aria-label={`Confirm withdrawing ${record.handle}`}>
          <span>Withdraw {record.handle}? It leaves the team's search and stays under Show history.</span>
          <button type="button" className="danger-button" disabled={busy} aria-busy={busy} onClick={() => void withdraw()}>
            {busy ? "Withdrawing…" : "Yes, withdraw"}
          </button>
          <button
            type="button"
            className="quiet-button"
            disabled={busy}
            onClick={() => {
              setConfirming(false);
              setProblem(null);
              toggle.current?.focus();
            }}
          >
            Cancel
          </button>
          {problem ? (
            <p className="dialog-refusal" role="alert">
              Could not withdraw {record.handle}: {problem}
            </p>
          ) : null}
        </div>
      ) : null}
    </li>
  );
}

/**
 * A project's memory, to be read and searched: what the team chose to remember, each entry in
 * its author's own words. Where the project is not archived the person may save an entry of
 * their own and withdraw a current one; nothing is ever edited in place.
 */
export function ProjectMemoryDialog({
  bridge,
  projectSlug,
  projectName,
  projects = [],
  archived = false,
  change,
  onClose,
}: {
  bridge: Bridge;
  projectSlug: string;
  projectName: string;
  /** Every project listed, archived ones too: a thread something came from is called as the sidebar calls it. */
  projects?: readonly ProjectView[] | undefined;
  /** An archived project's memory is read and searched only. */
  archived?: boolean | undefined;
  /** The board's change count: the entries are read again as the team adds to them. */
  change: number;
  onClose: () => void;
}) {
  const [filters, setFilters] = useState<MemoryFilters>(NO_MEMORY_FILTERS);
  const set = <K extends keyof MemoryFilters>(key: K, value: MemoryFilters[K]) => setFilters((was) => ({ ...was, [key]: value }));
  const memory = useMemorySearch(bridge, projectSlug, filters, change);

  // What is typed is asked for once the typing rests.
  const [typed, setTyped] = useState("");
  useEffect(() => {
    const timer = setTimeout(() => setFilters((was) => ({ ...was, query: typed.trim() })), SEARCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [typed]);
  // The search takes the keyboard once the dialog has opened (see the Team inbox).
  const search = useRef<HTMLInputElement>(null);
  useEffect(() => {
    search.current?.focus({ preventScroll: true });
  }, []);

  const [saving, setSaving] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  // What was said of the last save or withdrawal goes once another view of the memory is asked for.
  useEffect(() => setNotice(null), [filters.query, filters.kind, filters.topic, filters.history]);
  const saveFormId = useId();
  const changed = (words: string) => {
    setNotice(words);
    memory.refresh();
  };
  const clearFilters = () => {
    setTyped("");
    setFilters((was) => ({ ...NO_MEMORY_FILTERS, history: was.history }));
  };

  const withdraw = async (handle: string): Promise<string | null> => {
    const answer = await ask(bridge, projectSlug, { call: "memoryWithdraw", handle });
    if (!answer.ok) return answer.why;
    if (answer.reply.reply !== "memoryWithdrawn") return `the host answered ${answer.reply.reply}`;
    changed(`Withdrew ${answer.reply.withdrawn.handle}.`);
    return null;
  };

  const { found } = memory;
  const narrowed = memoryNarrowed(filters);
  const count = !found ? null : found.truncated ? `${found.records.length} of ${entriesWord(found.total)}` : entriesWord(found.total);

  return (
    <Dialog kind="wide" labelledBy="project-memory-title" onClose={onClose}>
      <div className="project-memory">
        <header className="project-memory-head">
          <div className="dialog-header">
            <div className="project-memory-title">
              <h2 id="project-memory-title">Memory</h2>
              <span className="project-memory-of" aria-live="polite">
                {projectName}
                {count ? ` · ${count}` : ""}
              </span>
            </div>
            <p className="dialog-help">
              The team records decisions, findings, attempts and verifications for this project in their own words.
            </p>
          </div>
          <div className="project-memory-head-actions">
            <button type="button" className="quiet-button" disabled={memory.loading} aria-busy={memory.loading} onClick={memory.refresh}>
              Refresh
            </button>
            <button type="button" className="quiet-button" onClick={onClose}>
              Close
            </button>
          </div>
        </header>

        <div className="project-memory-filters" role="group" aria-label="Filter memory entries">
          <input
            type="search"
            className="project-memory-search"
            aria-label="Search memory"
            placeholder="Search words, a handle, an author or a task…"
            value={typed}
            maxLength={256}
            onChange={(event) => setTyped(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") set("query", typed.trim());
            }}
            autoComplete="off"
            spellCheck={false}
            ref={search}
          />
          <select aria-label="Filter by kind" data-active={filters.kind !== "all" ? "true" : undefined} value={filters.kind} onChange={(event) => set("kind", event.target.value as "all" | MemoryKind)}>
            <option value="all">All kinds</option>
            {MEMORY_KINDS.map((kind) => (
              <option key={kind} value={kind}>
                {MEMORY_KIND_LABELS[kind]}
              </option>
            ))}
          </select>
          <select aria-label="Filter by topic" data-active={filters.topic !== "all" ? "true" : undefined} value={filters.topic} onChange={(event) => set("topic", event.target.value as "all" | MemoryTopic)}>
            <option value="all">All topics</option>
            {MEMORY_TOPICS.map((topic) => (
              <option key={topic} value={topic}>
                {MEMORY_TOPIC_LABELS[topic]}
              </option>
            ))}
          </select>
          <label className="project-memory-history" title="Also show entries since superseded or withdrawn, and those of a cancelled task">
            <input type="checkbox" checked={filters.history} onChange={(event) => set("history", event.target.checked)} />
            Show history
          </label>
          {!archived ? (
            <button type="button" className="primary-button" aria-expanded={saving} aria-controls={saveFormId} onClick={() => setSaving((was) => !was)}>
              + Save entry
            </button>
          ) : null}
        </div>

        <div className="project-memory-list" role="region" aria-label="Memory entries" aria-busy={memory.loading} tabIndex={0}>
          {archived ? (
            <p className="project-memory-archived" role="note">
              This thread is archived. Its memory is read-only until the thread is restored.
            </p>
          ) : null}
          {saving && !archived ? (
            <MemorySaveForm
              id={saveFormId}
              bridge={bridge}
              project={projectSlug}
              onSaved={(handle) => {
                setSaving(false);
                changed(`Saved ${handle}.`);
              }}
              onCancel={() => setSaving(false)}
            />
          ) : null}
          {notice ? (
            <p className="dialog-note" role="status">
              {notice}
            </p>
          ) : null}
          {memory.problem ? (
            <p className="dialog-refusal" role="alert">
              Could not read this thread's memory: {memory.problem}
            </p>
          ) : !found ? (
            <p className="project-memory-empty">Reading…</p>
          ) : found.records.length === 0 ? (
            narrowed ? (
              <div className="project-memory-empty">
                <p>No entries match this search.</p>
                <button type="button" className="quiet-button" onClick={clearFilters}>
                  Clear filters
                </button>
              </div>
            ) : (
              <div className="project-memory-empty">
                <p className="project-memory-empty-title">{filters.history ? "No memory entries yet" : "No current memory entries"}</p>
                <p>
                  The team saves what is worth keeping as it finishes and checks tasks{archived ? "." : ", and you can save an entry of your own."}
                  {filters.history ? "" : " Entries since superseded or withdrawn are under Show history."}
                </p>
              </div>
            )
          ) : (
            <>
              <ol className="memory-entries">
                {found.records.map((record) => (
                  <MemoryEntry
                    key={record.handle}
                    record={record}
                    origin={record.originThread && originThreadLabel(projects, projectSlug, record.originThread)}
                    onWithdraw={archived ? undefined : withdraw}
                  />
                ))}
              </ol>
              {found.truncated ? (
                <p className="project-memory-more">
                  These are the first {found.records.length} of {found.total}, best match and newest first. Narrow the search to reach the others.
                </p>
              ) : null}
            </>
          )}
        </div>
      </div>
    </Dialog>
  );
}
