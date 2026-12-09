// Zero-dependency XSS-safe React Markdown renderer for the History viewer (`A2-17`, `#37`).
// Never uses `dangerouslySetInnerHTML`, never emits `<img>` elements, and allows only `http:` / `https:` links.

import { Fragment, type MouseEvent, type ReactNode } from "react";
import { insideTheShell, openExternalLink } from "../host/tauriShell";
import { cleanPlainUrl } from "../terminal/links";

import { splitTableCells } from "./specsFolder";

type InternalLinkResolver = (href: string) => (() => void) | null;
type FenceRenderer = (lang: string, code: string) => ReactNode | null;

function handleExternalClick(href: string) {
  return (event: MouseEvent<HTMLAnchorElement>) => {
    if (!insideTheShell()) {
      return;
    }
    event.preventDefault();
    void openExternalLink(href);
  };
}

/** Renders plain text with bare `http://` and `https://` URLs turned into safe external links. */
export function LinkifiedText({ text }: { text: string }) {
  const parts: ReactNode[] = [];
  let cursor = 0;
  let idx = 0;
  for (const match of text.matchAll(/https?:\/\/[^\s<>"`]+/gi)) {
    const start = match.index;
    const before = start > 0 ? text[start - 1] : undefined;
    const cleaned = cleanPlainUrl(match[0], before);
    const safe = cleaned ? safeHttpUrl(cleaned) : null;
    if (!cleaned || !safe) {
      continue;
    }
    if (start > cursor) {
      parts.push(<Fragment key={`t-${idx++}`}>{text.slice(cursor, start)}</Fragment>);
    }
    parts.push(
      <a key={`u-${idx++}`} className="md-link" href={safe} target="_blank" rel="noopener noreferrer" onClick={handleExternalClick(safe)}>
        {cleaned}
      </a>,
    );
    cursor = start + cleaned.length;
  }
  if (parts.length === 0) {
    return <>{text}</>;
  }
  if (cursor < text.length) {
    parts.push(<Fragment key={`t-${idx++}`}>{text.slice(cursor)}</Fragment>);
  }
  return <>{parts}</>;
}

/** Validates an href and returns it only when it parses as an `http:` or `https:` URL. */
export function safeHttpUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!/^https?:\/\//i.test(trimmed)) {
    return null;
  }
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return parsed.href;
    }
    return null;
  } catch {
    return null;
  }
}

/** Parses inline Markdown (code spans, images rendered as text, links, bold, italic, strike, bare URLs). */
function renderInline(source: string, keyPrefix: string, resolveLink?: InternalLinkResolver): ReactNode[] {
  const out: ReactNode[] = [];
  let rest = source;
  let idx = 0;

  while (rest.length > 0) {
    // 1. Inline code span: `...`
    const codeMatch = /^`([^`\n]+)`/.exec(rest);
    if (codeMatch) {
      out.push(
        <code key={`${keyPrefix}-c${idx++}`} className="md-inline-code">
          {codeMatch[1]}
        </code>,
      );
      rest = rest.slice(codeMatch[0].length);
      continue;
    }

    // 2. Markdown image ![alt](url) -> NEVER render <img> (#37); emit plain alt text only.
    const imgMatch = /^!\[([^\]]*)\]\(([^)\s]+(?:\s+"[^"]*")?)\)/.exec(rest);
    if (imgMatch) {
      const alt = (imgMatch[1] ?? "").trim();
      out.push(
        <span key={`${keyPrefix}-img${idx++}`} className="md-image-text">
          {alt ? `[image: ${alt}]` : "[image]"}
        </span>,
      );
      rest = rest.slice(imgMatch[0].length);
      continue;
    }

    // 3. Markdown link [label](url) -> allow http:/https:, or caller-verified in-folder links
    const linkMatch = /^\[([^\]]+)\]\((?:<([^<>()\s]+)>|([^)\s]+))\)/.exec(rest);
    if (linkMatch) {
      const label = linkMatch[1] ?? "";
      const rawHref = linkMatch[2] ?? linkMatch[3] ?? "";
      const safe = safeHttpUrl(rawHref);
      if (safe) {
        out.push(
          <a key={`${keyPrefix}-a${idx++}`} className="md-link" href={safe} target="_blank" rel="noopener noreferrer" onClick={handleExternalClick(safe)}>
            {renderInline(label, `${keyPrefix}-al${idx}`, resolveLink)}
          </a>,
        );
      } else {
        const internal = resolveLink?.(rawHref) ?? null;
        if (internal) {
          out.push(
            <button key={`${keyPrefix}-il${idx++}`} type="button" className="md-link" onClick={internal}>
              {renderInline(label, `${keyPrefix}-ili${idx}`, resolveLink)}
            </button>,
          );
        } else {
          out.push(<Fragment key={`${keyPrefix}-badlink${idx++}`}>{label}</Fragment>);
        }
      }
      rest = rest.slice(linkMatch[0].length);
      continue;
    }

    // 4. Bold **...** or __...__
    const boldMatch = /^(?:\*\*([^*\n]+)\*\*|__([^_\n]+)__)/.exec(rest);
    if (boldMatch) {
      const inner = boldMatch[1] ?? boldMatch[2] ?? "";
      out.push(<strong key={`${keyPrefix}-b${idx++}`}>{renderInline(inner, `${keyPrefix}-bi${idx}`, resolveLink)}</strong>);
      rest = rest.slice(boldMatch[0].length);
      continue;
    }

    // 5. Strikethrough ~~...~~
    const strikeMatch = /^~~([^~\n]+)~~/.exec(rest);
    if (strikeMatch) {
      out.push(<del key={`${keyPrefix}-s${idx++}`}>{renderInline(strikeMatch[1] ?? "", `${keyPrefix}-si${idx}`, resolveLink)}</del>);
      rest = rest.slice(strikeMatch[0].length);
      continue;
    }

    // 6. Italic *...* (avoid breaking snake_case words)
    const italicMatch = /^\*([^*\n]+)\*/.exec(rest);
    if (italicMatch) {
      out.push(<em key={`${keyPrefix}-i${idx++}`}>{renderInline(italicMatch[1] ?? "", `${keyPrefix}-ii${idx}`, resolveLink)}</em>);
      rest = rest.slice(italicMatch[0].length);
      continue;
    }

    // 7. Bare https?:// URL
    const urlMatch = /^(https?:\/\/[^\s<>()[\]"']+)/.exec(rest);
    if (urlMatch) {
      const rawUrl = (urlMatch[1] ?? "").replace(/[.,;:!?]+$/, "");
      const safe = safeHttpUrl(rawUrl);
      if (safe) {
        out.push(
          <a key={`${keyPrefix}-u${idx++}`} className="md-link" href={safe} target="_blank" rel="noopener noreferrer" onClick={handleExternalClick(safe)}>
            {rawUrl}
          </a>,
        );
        rest = rest.slice(rawUrl.length);
        continue;
      }
    }

    // Consume plain text up to the next potential inline token character.
    const nextSpecial = rest.slice(1).search(/[`![*_~]|https?:\/\//i);
    if (nextSpecial === -1) {
      out.push(<Fragment key={`${keyPrefix}-t${idx++}`}>{rest}</Fragment>);
      break;
    }
    out.push(<Fragment key={`${keyPrefix}-t${idx++}`}>{rest.slice(0, nextSpecial + 1)}</Fragment>);
    rest = rest.slice(nextSpecial + 1);
  }

  return out;
}

/** Renders paragraph lines with explicit `<br />` between wrapped lines. */
function renderLines(lines: string[], keyPrefix: string, resolveLink?: InternalLinkResolver): ReactNode[] {
  return lines.map((line, i) => (
    <Fragment key={`${keyPrefix}-ln${i}`}>
      {i > 0 ? <br /> : null}
      {renderInline(line, `${keyPrefix}-in${i}`, resolveLink)}
    </Fragment>
  ));
}

const TABLE_SEP_CELL = /^:?-{1,}:?$/;

function isTableStart(lines: readonly string[], at: number): boolean {
  const head = lines[at] ?? "";
  const sep = lines[at + 1] ?? "";
  if (!head.includes("|") || !sep.includes("|") || !sep.includes("-")) {
    return false;
  }
  const headCells = splitTableCells(head);
  const sepCells = splitTableCells(sep);
  return headCells.length > 0 && headCells.length === sepCells.length && sepCells.every((cell) => TABLE_SEP_CELL.test(cell));
}

function isBlockStart(lines: readonly string[], at: number): boolean {
  const line = lines[at] ?? "";
  return (
    /^\s*```/.test(line) ||
    /^#{1,6}\s+/.test(line) ||
    /^\s*>\s?/.test(line) ||
    /^\s*(?:---+|\*\*\*+|___+)\s*$/.test(line) ||
    /^\s*[-*+]\s+/.test(line) ||
    /^\s*\d+\.\s+/.test(line) ||
    isTableStart(lines, at)
  );
}

/** A list line: its indent, its marker (`-`, `*`, `+`, or a number and a dot), and its words. */
const LIST_ITEM = /^(\s*)([-*+]|(\d+)\.)\s+(.*)$/;

interface ListItem {
  text: string;
  children: MdList[];
}
interface MdList {
  ordered: boolean;
  /** The number its first item has: an ordered list goes on counting from there. */
  start: number;
  indent: number;
  items: ListItem[];
}

/**
 * The lists a run of list lines holds. An item indented past the item above it is nested in
 * that item; one back at an earlier indent goes on that level's list; a change between numbered
 * and bulleted at the same indent starts a list beside the last.
 */
function parseLists(run: readonly string[]): MdList[] {
  const roots: MdList[] = [];
  const open: Array<{ list: MdList; parent: ListItem | null }> = [];
  for (const raw of run) {
    const match = LIST_ITEM.exec(raw);
    if (!match) continue;
    const indent = (match[1] ?? "").replace(/\t/g, "    ").length;
    const ordered = match[3] !== undefined;
    const item: ListItem = { text: match[4] ?? "", children: [] };
    const fresh = (): MdList => ({ ordered, start: ordered ? Number(match[3]) : 1, indent, items: [item] });
    while (open.length > 0 && indent < (open.at(-1)?.list.indent ?? 0)) {
      open.pop();
    }
    const top = open.at(-1);
    if (!top) {
      const list = fresh();
      roots.push(list);
      open.push({ list, parent: null });
    } else if (indent > top.list.indent) {
      const parent = top.list.items.at(-1) ?? null;
      const list = fresh();
      parent?.children.push(list);
      open.push({ list, parent });
    } else if (top.list.ordered === ordered) {
      top.list.items.push(item);
    } else {
      const list = fresh();
      (top.parent ? top.parent.children : roots).push(list);
      open[open.length - 1] = { list, parent: top.parent };
    }
  }
  return roots;
}

function renderList(list: MdList, key: string, resolveLink?: InternalLinkResolver): ReactNode {
  const items = list.items.map((item, idx) => {
    const itemKey = `${key}-${idx}`;
    const nested = item.children.map((child, at) => renderList(child, `${itemKey}-l${at}`, resolveLink));
    const taskMatch = list.ordered ? null : /^\[([ xX])\]\s+(.*)$/.exec(item.text);
    if (taskMatch) {
      const checked = (taskMatch[1] ?? "").toLowerCase() === "x";
      return (
        <li key={itemKey} className="md-task">
          <input type="checkbox" checked={checked} readOnly tabIndex={-1} aria-label={checked ? "Done" : "Not done"} />
          <span>{renderInline(taskMatch[2] ?? "", `${itemKey}-i`, resolveLink)}</span>
          {nested}
        </li>
      );
    }
    return (
      <li key={itemKey}>
        {renderInline(item.text, `${itemKey}-i`, resolveLink)}
        {nested}
      </li>
    );
  });
  return list.ordered ? (
    <ol key={key} className="md-list" start={list.start !== 1 ? list.start : undefined}>
      {items}
    </ol>
  ) : (
    <ul key={key} className="md-list">
      {items}
    </ul>
  );
}

/** Safe Markdown renderer for assistant prose, compaction summaries, and spec documents (`A2-17`). */
export function SafeMarkdown({
  text,
  headingLevels = "subordinate",
  resolveLink,
  renderFence,
}: {
  text: string;
  headingLevels?: "subordinate" | "document";
  resolveLink?: InternalLinkResolver | undefined;
  renderFence?: FenceRenderer | undefined;
}) {
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  const blocks: ReactNode[] = [];
  let i = 0;
  let blockId = 0;

  while (i < lines.length) {
    const line = lines[i] ?? "";
    if (line.trim() === "") {
      i += 1;
      continue;
    }

    // Fenced code block
    const fence = /^\s*```([\w.+-]*)\s*$/.exec(line);
    if (fence) {
      const lang = fence[1] ?? "";
      const codeLines: string[] = [];
      i += 1;
      while (i < lines.length && !/^\s*```\s*$/.test(lines[i] ?? "")) {
        codeLines.push(lines[i] ?? "");
        i += 1;
      }
      if (i < lines.length) {
        i += 1;
      }
      const code = codeLines.join("\n");
      const custom = renderFence?.(lang, code) ?? null;
      if (custom !== null) {
        blocks.push(<Fragment key={`b-${blockId++}`}>{custom}</Fragment>);
        continue;
      }
      blocks.push(
        <pre key={`b-${blockId++}`} className="md-code" data-lang={lang || undefined}>
          <code>{code}</code>
        </pre>,
      );
      continue;
    }

    // Horizontal rule
    if (/^\s*(?:---+|\*\*\*+|___+)\s*$/.test(line)) {
      blocks.push(<hr key={`b-${blockId++}`} className="md-hr" />);
      i += 1;
      continue;
    }

    // Heading (#..######) -> subordinate h3..h6 in History, or document h1..h6 in Specs viewer
    const heading = /^(#{1,6})\s+(.*)$/.exec(line);
    if (heading) {
      const level = heading[1]?.length ?? 1;
      const content = renderInline((heading[2] ?? "").trim(), `h-${blockId}`, resolveLink);
      const cls = `md-h md-h${level} md-heading`;
      const effective = headingLevels === "document" ? level : Math.min(6, level + 2);
      if (effective === 1) {
        blocks.push(<h1 key={`b-${blockId++}`} className={cls}>{content}</h1>);
      } else if (effective === 2) {
        blocks.push(<h2 key={`b-${blockId++}`} className={cls}>{content}</h2>);
      } else if (effective === 3) {
        blocks.push(<h3 key={`b-${blockId++}`} className={cls}>{content}</h3>);
      } else if (effective === 4) {
        blocks.push(<h4 key={`b-${blockId++}`} className={cls}>{content}</h4>);
      } else if (effective === 5) {
        blocks.push(<h5 key={`b-${blockId++}`} className={cls}>{content}</h5>);
      } else {
        blocks.push(<h6 key={`b-${blockId++}`} className={cls}>{content}</h6>);
      }
      i += 1;
      continue;
    }

    // GFM pipe table
    if (isTableStart(lines, i)) {
      const headCells = splitTableCells(lines[i] ?? "");
      i += 2;
      const bodyRows: string[][] = [];
      while (i < lines.length && (lines[i] ?? "").trim() !== "" && (lines[i] ?? "").includes("|")) {
        bodyRows.push(splitTableCells(lines[i] ?? ""));
        i += 1;
      }
      const key = `tbl-${blockId++}`;
      blocks.push(
        <div key={key} className="md-table">
          <table>
            <thead>
              <tr>
                {headCells.map((cell, colIdx) => (
                  <th key={`${key}-h${colIdx}`}>{renderInline(cell, `${key}-hi${colIdx}`, resolveLink)}</th>
                ))}
              </tr>
            </thead>
            {bodyRows.length > 0 ? (
              <tbody>
                {bodyRows.map((row, rowIdx) => (
                  <tr key={`${key}-r${rowIdx}`}>
                    {headCells.map((_, colIdx) => (
                      <td key={`${key}-r${rowIdx}-c${colIdx}`}>
                        {renderInline(row[colIdx] ?? "", `${key}-r${rowIdx}-ci${colIdx}`, resolveLink)}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            ) : null}
          </table>
        </div>,
      );
      continue;
    }

    // Blockquote
    if (/^\s*>\s?/.test(line)) {
      const quoteLines: string[] = [];
      while (i < lines.length && /^\s*>\s?/.test(lines[i] ?? "")) {
        quoteLines.push((lines[i] ?? "").replace(/^\s*>\s?/, ""));
        i += 1;
      }
      blocks.push(
        <blockquote key={`b-${blockId++}`} className="md-quote">
          {renderLines(quoteLines, `q-${blockId}`, resolveLink)}
        </blockquote>,
      );
      continue;
    }

    // Lists, ordered and unordered (with GFM task-list checkboxes): a run of list lines, items
    // indented under an item nested in it.
    if (LIST_ITEM.test(line)) {
      const run: string[] = [];
      while (i < lines.length && LIST_ITEM.test(lines[i] ?? "")) {
        run.push(lines[i] ?? "");
        i += 1;
      }
      const at = blockId++;
      parseLists(run).forEach((list, idx) => blocks.push(renderList(list, `l-${at}-${idx}`, resolveLink)));
      continue;
    }

    // Paragraph: collect contiguous non-blank, non-block-start lines
    const paraLines: string[] = [line];
    i += 1;
    while (i < lines.length && (lines[i] ?? "").trim() !== "" && !isBlockStart(lines, i)) {
      paraLines.push(lines[i] ?? "");
      i += 1;
    }
    const key = `p-${blockId++}`;
    blocks.push(
      <p key={key} className="md-p">
        {renderLines(paraLines, key, resolveLink)}
      </p>,
    );
  }

  return <div className="md-root">{blocks}</div>;
}
