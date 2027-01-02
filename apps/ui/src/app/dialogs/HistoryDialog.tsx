import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { HistoryItemView } from "../../bindings/HistoryItemView";
import type { MemberView } from "../../bindings/MemberView";
import type { ProjectView } from "../../bindings/ProjectView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { formatUtcTime } from "../boardMessages";
import { SafeMarkdown } from "../markdown";
import { Dialog } from "../parts";
import { HIRED_AS_ADVISOR_TIP, hiredAs, originThreadLabel, roleName } from "../projectForms";
import { CopyToCounselDialog } from "./CopyToCounselDialog";

const CURSOR_LIMIT = 120;
const MAX_SEARCH_CHARS = 1000;

/** Classifies a tool name for subtle visual color coding (call-only: no outputs/diffs, `#11`). */
function toolTone(name: string): "read" | "edit" | "exec" | "board" | "other" {
  const lower = name.toLowerCase();
  if (/^(read|glob|grep|find|search|ls|list|view|cat)/.test(lower)) {
    return "read";
  }
  if (/^(edit|write|patch|create|delete|apply|multi_edit|replace)/.test(lower)) {
    return "edit";
  }
  if (/^(bash|shell|exec|run|terminal|command|cmd)/.test(lower)) {
    return "exec";
  }
  if (lower.startsWith("cf4") || lower.includes("board") || lower.includes("task") || lower.includes("consensflow")) {
    return "board";
  }
  return "other";
}

/** Deduplicates items preserving oldest-first chronological order when prepending older pages. */
function prependUnique(older: HistoryItemView[], current: HistoryItemView[]): HistoryItemView[] {
  const seen = new Set(current.map((item) => item.id));
  const fresh = older.filter((item) => !seen.has(item.id));
  return [...fresh, ...current];
}

/** Whether a history entry is conversational prose eligible for user-initiated copy to Counsel. */
function isCopyableItem(item: HistoryItemView): boolean {
  return item.kind === "prompt" || item.kind === "text";
}

function promptSpeakerLabel(item: HistoryItemView): string {
  const meta = item.meta;
  return meta?.from ? (meta.to ? `${meta.from} → ${meta.to}` : meta.from) : "Prompt";
}

/** Formats one or more selected conversational history entries in chronological order. */
function formatHistoryExcerpt(selected: readonly HistoryItemView[], memberName: string): string {
  if (selected.length === 1) {
    return selected[0]!.text;
  }
  return selected
    .map((item) => {
      const speaker = item.kind === "prompt" ? promptSpeakerLabel(item) : `@${memberName}`;
      return `${speaker}:\n${item.text}`;
    })
    .join("\n\n");
}

function HistoryBlock({
  item,
  origin,
  canCopy,
  selecting,
  selected,
  onToggleSelect,
  onCopySingle,
}: {
  item: HistoryItemView;
  /** The thread a conversation kept by a fork was held in, on its heading. */
  origin: string | undefined;
  canCopy: boolean;
  selecting: boolean;
  selected: boolean;
  onToggleSelect: (id: string) => void;
  onCopySingle: (item: HistoryItemView) => void;
}) {
  const stamp = item.atMs !== undefined ? formatUtcTime(item.atMs) : null;
  const meta = item.meta;

  if (item.kind === "notice") {
    return (
      <div className="history-item" data-kind="notice" data-id={item.id} title={stamp ?? undefined}>
        <span className="history-notice-text">
          <span>{item.text}</span>
          {meta?.taskId ? <span className="history-notice-pill">{meta.taskId}</span> : null}
          {meta?.runsOn ? <span className="history-notice-pill">{meta.runsOn}</span> : null}
          {origin ? <span className="history-notice-pill">before the fork, in {origin}</span> : null}
        </span>
      </div>
    );
  }

  if (item.kind === "prompt") {
    const label = promptSpeakerLabel(item);
    return (
      <article className="history-item" data-kind="prompt" data-id={item.id} data-selected={selecting && selected ? "true" : undefined}>
        {stamp ? <time className="history-time">{stamp}</time> : null}
        <div className="history-prompt-head">
          {selecting ? (
            <label className="history-select-check">
              <input
                type="checkbox"
                checked={selected}
                aria-label={`Select prompt ${item.id} to copy`}
                onChange={() => onToggleSelect(item.id)}
              />
            </label>
          ) : null}
          <span>{label}</span>
          {meta?.taskId ? <span className="history-prompt-meta">{meta.taskId}</span> : null}
          {meta?.messageId ? <span className="history-prompt-meta">{meta.messageId}</span> : null}
        </div>
        <p className="history-prompt-body">{item.text}</p>
        {canCopy && !selecting ? (
          <div className="history-item-actions">
            <button type="button" className="history-copy-btn" onClick={() => onCopySingle(item)}>
              Copy to Counsel
            </button>
          </div>
        ) : null}
      </article>
    );
  }

  if (item.kind === "text") {
    return (
      <article className="history-item" data-kind="text" data-id={item.id} data-selected={selecting && selected ? "true" : undefined}>
        {stamp ? <time className="history-time">{stamp}</time> : null}
        {selecting ? (
          <div className="history-text-select-head">
            <label className="history-select-check">
              <input
                type="checkbox"
                checked={selected}
                aria-label={`Select reply ${item.id} to copy`}
                onChange={() => onToggleSelect(item.id)}
              />
              <span>Select</span>
            </label>
          </div>
        ) : null}
        <SafeMarkdown text={item.text} />
        {canCopy && !selecting ? (
          <div className="history-item-actions">
            <button type="button" className="history-copy-btn" onClick={() => onCopySingle(item)}>
              Copy to Counsel
            </button>
          </div>
        ) : null}
      </article>
    );
  }

  if (item.kind === "thinking") {
    const firstLine = item.text.split("\n")[0]?.trim() ?? "";
    const preview = firstLine.length > 96 ? `${firstLine.slice(0, 96)}…` : firstLine;
    return (
      <article className="history-item" data-kind="thinking" data-id={item.id}>
        {stamp ? <time className="history-time">{stamp}</time> : null}
        <details className="history-thinking">
          <summary>
            <span>Thinking</span>
            {preview ? <span className="history-thinking-preview">— {preview}</span> : null}
          </summary>
          <p className="history-thinking-body">{item.text}</p>
        </details>
      </article>
    );
  }

  if (item.kind === "tool") {
    const name = meta?.tool ?? item.text.split(/\s+/)[0] ?? "Tool";
    const detail = meta?.detail ?? item.text.slice(name.length).trim();
    return (
      <div className="history-item" data-kind="tool" data-id={item.id} title={stamp ?? undefined}>
        <span className="history-tool-name" data-tone={toolTone(name)}>
          {name}
        </span>
        {detail ? <span className="history-tool-detail">{detail}</span> : null}
        {stamp ? <time className="history-time">{stamp}</time> : null}
      </div>
    );
  }

  // Compaction summary (violet expandable)
  return (
    <article className="history-item" data-kind="compaction" data-id={item.id}>
      {stamp ? <time className="history-time">{stamp}</time> : null}
      <details className="history-compaction">
        <summary>Conversation compacted</summary>
        <div className="history-compaction-body">
          <SafeMarkdown text={item.text} />
        </div>
      </details>
    </article>
  );
}

/**
 * CF3-style single-stream History viewer for the Chief, Counsel, and Workers (`A2-17`).
 * Loads newest items at the bottom and prepends earlier cursor pages upward without scroll jump.
 */
export function HistoryDialog({
  bridge,
  project,
  projects = [],
  member,
  counsels,
  onClose,
}: {
  bridge: Bridge;
  project: string;
  /** Every project listed, archived ones too: a thread something came from is called as the sidebar calls it. */
  projects?: readonly ProjectView[] | undefined;
  member: MemberView;
  /** Active Counsel seats on the board; enables explicit user-initiated copy to another Counsel (`ITCS-03`). */
  counsels?: MemberView[] | undefined;
  onClose: () => void;
}) {
  const [words, setWords] = useState("");
  const [query, setQuery] = useState<{ find: string | null; tools: boolean; dialogue: boolean; seq: number }>({
    find: null,
    tools: false,
    dialogue: false,
    seq: 0,
  });
  const [items, setItems] = useState<HistoryItemView[]>([]);
  const [earlier, setEarlier] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [selecting, setSelecting] = useState(false);
  const [selectedIds, setSelectedIds] = useState<ReadonlySet<string>>(() => new Set());
  const [copyDraft, setCopyDraft] = useState<{ text: string; source: string } | null>(null);
  const [copiedNotice, setCopiedNotice] = useState<string | null>(null);

  const eligibleCounsels = useMemo(
    () => (counsels ?? []).filter((m) => m.role === "counsel" && m.name !== member.name),
    [counsels, member.name],
  );
  const canCopy = eligibleCounsels.length > 0;
  const activeSelecting = selecting && canCopy;
  const selectedItems = useMemo(
    () => items.filter((item) => isCopyableItem(item) && selectedIds.has(item.id)),
    [items, selectedIds],
  );

  useEffect(() => {
    setSelecting(false);
    setSelectedIds(new Set());
    setCopyDraft(null);
    setCopiedNotice(null);
  }, [member.name]);

  const streamRef = useRef<HTMLDivElement>(null);
  // Scroll adjustment pending after items state commits: "bottom" on fresh load, or preserved offset on prepend.
  const scrollIntent = useRef<{ mode: "bottom" } | { mode: "preserve"; below: number } | null>(null);

  useEffect(() => {
    let gone = false;
    setLoading(true);
    setRefusal(null);
    setSelectedIds(new Set());
    void ask(bridge, project, {
      call: "history",
      of: member.name,
      page: null,
      find: query.find,
      tools: query.tools,
      ...(query.dialogue ? { dialogue: true } : {}),
      limit: CURSOR_LIMIT,
    }).then((answer) => {
      if (gone) {
        return;
      }
      setLoading(false);
      if (answer.ok && answer.reply.reply === "history") {
        scrollIntent.current = { mode: "bottom" };
        setItems(answer.reply.items);
        setEarlier(answer.reply.earlier ?? null);
        setRefusal(null);
      } else {
        setItems([]);
        setEarlier(null);
        setRefusal(answer.ok ? `the host answered ${answer.reply.reply}` : answer.why);
      }
    });
    return () => {
      gone = true;
    };
  }, [bridge, project, member.name, query]);

  useLayoutEffect(() => {
    const el = streamRef.current;
    const intent = scrollIntent.current;
    if (!el || !intent) {
      return;
    }
    scrollIntent.current = null;
    if (intent.mode === "bottom") {
      el.scrollTop = el.scrollHeight;
    } else {
      el.scrollTop = Math.max(0, el.scrollHeight - intent.below);
    }
  }, [items]);

  const loadEarlier = useCallback(async () => {
    if (!earlier || loadingOlder) {
      return;
    }
    const cursor = earlier;
    setLoadingOlder(true);
    const el = streamRef.current;
    const below = el ? el.scrollHeight - el.scrollTop : 0;
    const answer = await ask(bridge, project, {
      call: "history",
      of: member.name,
      page: null,
      find: query.find,
      tools: query.tools,
      ...(query.dialogue ? { dialogue: true } : {}),
      before: cursor,
      limit: CURSOR_LIMIT,
    });
    setLoadingOlder(false);
    if (answer.ok && answer.reply.reply === "history") {
      const olderItems = answer.reply.items;
      scrollIntent.current = { mode: "preserve", below };
      setItems((prev) => prependUnique(olderItems, prev));
      setEarlier(answer.reply.earlier ?? null);
      setRefusal(null);
    } else {
      setRefusal(answer.ok ? `the host answered ${answer.reply.reply}` : answer.why);
    }
  }, [bridge, project, member.name, query.find, query.tools, query.dialogue, earlier, loadingOlder]);

  const submitSearch = (nextWords: string) => {
    const trimmed = nextWords.trim().slice(0, MAX_SEARCH_CHARS);
    setQuery((prev) => ({ ...prev, find: trimmed === "" ? null : trimmed, seq: prev.seq + 1 }));
  };

  const toggleSelect = useCallback((id: string) => {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const openSingleCopy = useCallback(
    (item: HistoryItemView) => {
      setCopyDraft({
        text: item.text,
        source: `from @${member.name} history`,
      });
    },
    [member.name],
  );

  const openMultiCopy = () => {
    if (selectedItems.length === 0) {
      return;
    }
    setCopyDraft({
      text: formatHistoryExcerpt(selectedItems, member.name),
      source: `from @${member.name} history`,
    });
  };

  const emptyMessage =
    query.find && query.dialogue
      ? `No dialogue entries matched "${query.find}".`
      : query.find
        ? `No history entries matched "${query.find}".`
        : query.dialogue
          ? `No dialogue entries recorded for @${member.name} yet.`
          : `No history recorded for @${member.name} yet.`;

  return (
    <>
      <Dialog kind="history" labelledBy="history-title" onClose={onClose}>
        <div className="history-shell">
          <header className="history-header">
            <div className="history-title-group">
              <h2 id="history-title">History</h2>
              <span className="history-member-badge">@{member.name}</span>
              <span className="history-role-tag">
                {member.isConsensusCoordinator ? "consensus coordinator" : roleName(member.role)}
              </span>
              {hiredAs(member) ? (
                <span className="history-role-origin" title={HIRED_AS_ADVISOR_TIP}>
                  {hiredAs(member)}
                </span>
              ) : null}
            </div>
            <div className="history-controls">
              <form
                className="history-search"
                onSubmit={(event) => {
                  event.preventDefault();
                  submitSearch(words);
                }}
              >
                <input
                  aria-label={`Search ${member.name}'s history`}
                  placeholder="Search history…"
                  maxLength={MAX_SEARCH_CHARS}
                  value={words}
                  onChange={(event) => setWords(event.target.value)}
                />
                {words !== "" || query.find !== null ? (
                  <button
                    type="button"
                    className="history-search-clear"
                    aria-label="Clear search"
                    title="Clear search"
                    onClick={() => {
                      setWords("");
                      setQuery((prev) => ({ ...prev, find: null, seq: prev.seq + 1 }));
                    }}
                  >
                    ×
                  </button>
                ) : null}
              </form>
              <button
                type="button"
                className="history-pill"
                aria-pressed={query.dialogue}
                onClick={() =>
                  setQuery((prev) => {
                    const nextDialogue = !prev.dialogue;
                    return { ...prev, dialogue: nextDialogue, tools: nextDialogue ? false : prev.tools, seq: prev.seq + 1 };
                  })
                }
              >
                Dialogue only
              </button>
              <button
                type="button"
                className="history-pill"
                aria-pressed={query.tools}
                onClick={() =>
                  setQuery((prev) => {
                    const nextTools = !prev.tools;
                    return { ...prev, tools: nextTools, dialogue: nextTools ? false : prev.dialogue, seq: prev.seq + 1 };
                  })
                }
              >
                Tool calls
              </button>
              {canCopy ? (
                <button
                  type="button"
                  className="history-pill"
                  aria-pressed={activeSelecting}
                  onClick={() => {
                    setSelecting((was) => !was);
                    setSelectedIds(new Set());
                  }}
                >
                  Select to copy
                </button>
              ) : null}
              <button
                type="button"
                className="history-icon-btn"
                aria-label="Refresh history"
                title="Refresh history"
                disabled={loading}
                onClick={() => setQuery((prev) => ({ ...prev, seq: prev.seq + 1 }))}
              >
                ↻
              </button>
              <button
                type="button"
                className="history-icon-btn"
                aria-label="Close history"
                title="Close"
                onClick={onClose}
              >
                ×
              </button>
            </div>
          </header>

          {activeSelecting ? (
            <div className="history-select-bar" role="region" aria-label="Copy selection">
              <span className="history-select-count" aria-live="polite">
                {selectedItems.length} selected
              </span>
              <span className="history-select-hint">Select conversational turns to preview and copy to Counsel.</span>
              <div className="history-select-actions">
                <button
                  type="button"
                  className="quiet-button"
                  onClick={() => {
                    setSelecting(false);
                    setSelectedIds(new Set());
                  }}
                >
                  Cancel
                </button>
                <button
                  type="button"
                  className="primary-button"
                  disabled={selectedItems.length === 0}
                  onClick={openMultiCopy}
                >
                  Preview &amp; copy to Counsel…
                </button>
              </div>
            </div>
          ) : null}

          {copiedNotice ? (
            <div className="counsel-copy-banner" role="status" aria-live="polite">
              <span>{copiedNotice}</span>
              <button
                type="button"
                className="note-dismiss"
                aria-label="Dismiss copy confirmation"
                title="Dismiss"
                onClick={() => setCopiedNotice(null)}
              >
                ×
              </button>
            </div>
          ) : null}

          {refusal ? (
            <p className="dialog-refusal" role="alert" style={{ margin: "12px 20px 0" }}>
              {refusal}
            </p>
          ) : null}

          <div ref={streamRef} className="history-stream" role="log" aria-label={`History stream of @${member.name}`}>
            {earlier !== null ? (
              <button
                type="button"
                className="history-earlier"
                disabled={loadingOlder}
                onClick={() => void loadEarlier()}
              >
                {loadingOlder ? "Loading earlier history…" : "… earlier history, click to load"}
              </button>
            ) : null}
            {loading && items.length === 0 ? (
              <p className="history-empty">Reading…</p>
            ) : items.length === 0 && !refusal ? (
              <p className="history-empty">{emptyMessage}</p>
            ) : (
              items.map((item) => (
                <HistoryBlock
                  key={item.id}
                  item={item}
                  origin={item.meta?.originThread && originThreadLabel(projects, project, item.meta.originThread)}
                  canCopy={canCopy}
                  selecting={activeSelecting}
                  selected={selectedIds.has(item.id)}
                  onToggleSelect={toggleSelect}
                  onCopySingle={openSingleCopy}
                />
              ))
            )}
          </div>
        </div>
      </Dialog>
      {copyDraft ? (
        <CopyToCounselDialog
          bridge={bridge}
          project={project}
          counsels={eligibleCounsels}
          initialText={copyDraft.text}
          sourceLabel={copyDraft.source}
          onSent={(messageId, to) => {
            setSelecting(false);
            setSelectedIds(new Set());
            setCopiedNotice(`Sent copy ${messageId} to @${to}.`);
          }}
          onClose={() => setCopyDraft(null)}
        />
      ) : null}
    </>
  );
}
