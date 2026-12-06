// Zero-dependency XSS-safe React Markdown renderer for the History viewer (`A2-17`, `#37`).
// Never uses `dangerouslySetInnerHTML`, never emits `<img>` elements, and allows only `http:` / `https:` links.

import { Fragment, type MouseEvent, type ReactNode } from "react";
import { insideTheShell, openExternalLink } from "../host/tauriShell";
import { cleanPlainUrl } from "../terminal/links";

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
function renderInline(source: string, keyPrefix: string): ReactNode[] {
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

    // 3. Markdown link [label](url) -> allow ONLY http:/https:
    const linkMatch = /^\[([^\]]+)\]\(([^)\s]+)\)/.exec(rest);
    if (linkMatch) {
      const label = linkMatch[1] ?? "";
      const safe = safeHttpUrl(linkMatch[2] ?? "");
      if (safe) {
        out.push(
          <a key={`${keyPrefix}-a${idx++}`} className="md-link" href={safe} target="_blank" rel="noopener noreferrer" onClick={handleExternalClick(safe)}>
            {renderInline(label, `${keyPrefix}-al${idx}`)}
          </a>,
        );
      } else {
        out.push(<Fragment key={`${keyPrefix}-badlink${idx++}`}>{label}</Fragment>);
      }
      rest = rest.slice(linkMatch[0].length);
      continue;
    }

    // 4. Bold **...** or __...__
    const boldMatch = /^(?:\*\*([^*\n]+)\*\*|__([^_\n]+)__)/.exec(rest);
    if (boldMatch) {
      const inner = boldMatch[1] ?? boldMatch[2] ?? "";
      out.push(<strong key={`${keyPrefix}-b${idx++}`}>{renderInline(inner, `${keyPrefix}-bi${idx}`)}</strong>);
      rest = rest.slice(boldMatch[0].length);
      continue;
    }

    // 5. Strikethrough ~~...~~
    const strikeMatch = /^~~([^~\n]+)~~/.exec(rest);
    if (strikeMatch) {
      out.push(<del key={`${keyPrefix}-s${idx++}`}>{renderInline(strikeMatch[1] ?? "", `${keyPrefix}-si${idx}`)}</del>);
      rest = rest.slice(strikeMatch[0].length);
      continue;
    }

    // 6. Italic *...* (avoid breaking snake_case words)
    const italicMatch = /^\*([^*\n]+)\*/.exec(rest);
    if (italicMatch) {
      out.push(<em key={`${keyPrefix}-i${idx++}`}>{renderInline(italicMatch[1] ?? "", `${keyPrefix}-ii${idx}`)}</em>);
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
function renderLines(lines: string[], keyPrefix: string): ReactNode[] {
  return lines.map((line, i) => (
    <Fragment key={`${keyPrefix}-ln${i}`}>
      {i > 0 ? <br /> : null}
      {renderInline(line, `${keyPrefix}-in${i}`)}
    </Fragment>
  ));
}

function isBlockStart(line: string): boolean {
  return (
    /^\s*```/.test(line) ||
    /^#{1,6}\s+/.test(line) ||
    /^\s*>\s?/.test(line) ||
    /^\s*(?:---+|\*\*\*+|___+)\s*$/.test(line) ||
    /^\s*[-*+]\s+/.test(line) ||
    /^\s*\d+\.\s+/.test(line)
  );
}

/** Safe Markdown renderer for assistant prose and compaction summaries (`A2-17`). */
export function SafeMarkdown({ text }: { text: string }) {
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
      blocks.push(
        <pre key={`b-${blockId++}`} className="md-code" data-lang={lang || undefined}>
          <code>{codeLines.join("\n")}</code>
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

    // Heading (#..######) -> subordinate h3..h6 inside dialogs
    const heading = /^(#{1,6})\s+(.*)$/.exec(line);
    if (heading) {
      const level = heading[1]?.length ?? 1;
      const content = renderInline((heading[2] ?? "").trim(), `h-${blockId}`);
      const cls = `md-h md-h${level}`;
      if (level === 1) {
        blocks.push(
          <h3 key={`b-${blockId++}`} className={cls}>
            {content}
          </h3>,
        );
      } else if (level === 2) {
        blocks.push(
          <h4 key={`b-${blockId++}`} className={cls}>
            {content}
          </h4>,
        );
      } else if (level === 3) {
        blocks.push(
          <h5 key={`b-${blockId++}`} className={cls}>
            {content}
          </h5>,
        );
      } else {
        blocks.push(
          <h6 key={`b-${blockId++}`} className={cls}>
            {content}
          </h6>,
        );
      }
      i += 1;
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
          {renderLines(quoteLines, `q-${blockId}`)}
        </blockquote>,
      );
      continue;
    }

    // Unordered list
    if (/^\s*[-*+]\s+/.test(line)) {
      const items: string[] = [];
      while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i] ?? "")) {
        items.push((lines[i] ?? "").replace(/^\s*[-*+]\s+/, ""));
        i += 1;
      }
      const key = `ul-${blockId++}`;
      blocks.push(
        <ul key={key} className="md-list">
          {items.map((item, idx) => (
            <li key={`${key}-${idx}`}>{renderInline(item, `${key}-i${idx}`)}</li>
          ))}
        </ul>,
      );
      continue;
    }

    // Ordered list
    if (/^\s*\d+\.\s+/.test(line)) {
      const items: string[] = [];
      while (i < lines.length && /^\s*\d+\.\s+/.test(lines[i] ?? "")) {
        items.push((lines[i] ?? "").replace(/^\s*\d+\.\s+/, ""));
        i += 1;
      }
      const key = `ol-${blockId++}`;
      blocks.push(
        <ol key={key} className="md-list">
          {items.map((item, idx) => (
            <li key={`${key}-${idx}`}>{renderInline(item, `${key}-i${idx}`)}</li>
          ))}
        </ol>,
      );
      continue;
    }

    // Paragraph: collect contiguous non-blank, non-block-start lines
    const paraLines: string[] = [line];
    i += 1;
    while (i < lines.length && (lines[i] ?? "").trim() !== "" && !isBlockStart(lines[i] ?? "")) {
      paraLines.push(lines[i] ?? "");
      i += 1;
    }
    const key = `p-${blockId++}`;
    blocks.push(
      <p key={key} className="md-p">
        {renderLines(paraLines, key)}
      </p>,
    );
  }

  return <div className="md-root">{blocks}</div>;
}
