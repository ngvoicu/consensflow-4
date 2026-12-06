import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { HistoryItemView } from "../../bindings/HistoryItemView";
import type { MemberView } from "../../bindings/MemberView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { SafeMarkdown } from "../markdown";
import { Dialog } from "../parts";
import { roleName } from "../projectForms";

const CURSOR_LIMIT = 120;
const MAX_SEARCH_CHARS = 1000;

/** Formats epoch milliseconds as `YYYY-MM-DD HH:MM` UTC for hover timestamps (`A2-17`). */
function formatUtcTime(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getUTCFullYear()}-${pad(d.getUTCMonth() + 1)}-${pad(d.getUTCDate())} ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())}`;
}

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

function HistoryBlock({ item }: { item: HistoryItemView }) {
  const stamp = item.atMs !== undefined ? formatUtcTime(item.atMs) : null;
  const meta = item.meta;

  if (item.kind === "notice") {
    return (
      <div className="history-item" data-kind="notice" data-id={item.id} title={stamp ?? undefined}>
        <span className="history-notice-text">
          <span>{item.text}</span>
          {meta?.taskId ? <span className="history-notice-pill">{meta.taskId}</span> : null}
          {meta?.runsOn ? <span className="history-notice-pill">{meta.runsOn}</span> : null}
        </span>
      </div>
    );
  }

  if (item.kind === "prompt") {
    const label = meta?.from ? (meta.to ? `${meta.from} → ${meta.to}` : meta.from) : "Prompt";
    return (
      <article className="history-item" data-kind="prompt" data-id={item.id}>
        {stamp ? <time className="history-time">{stamp}</time> : null}
        <div className="history-prompt-head">
          <span>{label}</span>
          {meta?.taskId ? <span className="history-prompt-meta">{meta.taskId}</span> : null}
          {meta?.messageId ? <span className="history-prompt-meta">{meta.messageId}</span> : null}
        </div>
        <p className="history-prompt-body">{item.text}</p>
      </article>
    );
  }

  if (item.kind === "text") {
    return (
      <article className="history-item" data-kind="text" data-id={item.id}>
        {stamp ? <time className="history-time">{stamp}</time> : null}
        <SafeMarkdown text={item.text} />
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
 * CF3-style single-stream History viewer for the Chief, Leads, and Workers (`A2-17`).
 * Loads newest items at the bottom and prepends earlier cursor pages upward without scroll jump.
 */
export function HistoryDialog({
  bridge,
  project,
  member,
  onClose,
}: {
  bridge: Bridge;
  project: string;
  member: MemberView;
  onClose: () => void;
}) {
  const who = member.role === "chief" ? "the Chief" : member.name;
  const [words, setWords] = useState("");
  const [query, setQuery] = useState<{ find: string | null; tools: boolean; seq: number }>({
    find: null,
    tools: false,
    seq: 0,
  });
  const [items, setItems] = useState<HistoryItemView[]>([]);
  const [earlier, setEarlier] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);

  const streamRef = useRef<HTMLDivElement>(null);
  // Scroll adjustment pending after items state commits: "bottom" on fresh load, or preserved offset on prepend.
  const scrollIntent = useRef<{ mode: "bottom" } | { mode: "preserve"; below: number } | null>(null);

  useEffect(() => {
    let gone = false;
    setLoading(true);
    setRefusal(null);
    void ask(bridge, project, {
      call: "history",
      of: member.name,
      page: null,
      find: query.find,
      tools: query.tools,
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
  }, [bridge, project, member.name, query.find, query.tools, earlier, loadingOlder]);

  const submitSearch = (nextWords: string) => {
    const trimmed = nextWords.trim().slice(0, MAX_SEARCH_CHARS);
    setQuery((prev) => ({ ...prev, find: trimmed === "" ? null : trimmed, seq: prev.seq + 1 }));
  };

  return (
    <Dialog kind="history" labelledBy="history-title" onClose={onClose}>
      <div className="history-shell">
        <header className="history-header">
          <div className="history-title-group">
            <h2 id="history-title">History</h2>
            <span className="history-member-badge">@{who}</span>
            <span className="history-role-tag">{roleName(member.role)}</span>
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
              aria-pressed={query.tools}
              onClick={() => setQuery((prev) => ({ ...prev, tools: !prev.tools, seq: prev.seq + 1 }))}
            >
              Tool calls
            </button>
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

        {refusal ? (
          <p className="dialog-refusal" role="alert" style={{ margin: "12px 20px 0" }}>
            {refusal}
          </p>
        ) : null}

        <div ref={streamRef} className="history-stream" role="log" aria-label={`History stream of ${who}`}>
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
            <p className="history-empty">
              {query.find ? `No history entries matched "${query.find}".` : `No history recorded for ${who} yet.`}
            </p>
          ) : (
            items.map((item) => <HistoryBlock key={item.id} item={item} />)
          )}
        </div>
      </div>
    </Dialog>
  );
}
