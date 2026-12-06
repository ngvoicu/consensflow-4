// Safe clickable web links (`http:` / `https:`) for xterm.js terminal panes:
// handles both OSC 8 hyperlinks and visible plain URLs (joining soft-wrapped rows), requiring
// Cmd+click on macOS or Ctrl+click elsewhere so plain clicks still focus and select text.

import type { IBufferCell, ILink, ILinkHandler, ILinkProvider, Terminal } from "@xterm/xterm";

const MAC = /Macintosh|Mac OS X/.test(globalThis.navigator?.userAgent ?? "");

/** The modifier key shown in terminal hover tooltips (`Cmd` on macOS, `Ctrl` elsewhere). */
export const LINK_MODIFIER = MAC ? "Cmd" : "Ctrl";

const MAX_URL_CHARS = 2048;
const MAX_LOGICAL_CELLS = 8192;
// Leave a small margin at the right edge in case a harness hard-wrapped a URL without soft-wrap flag.
const PLAIN_LINK_EDGE_COLUMNS = 4;

/** Whether a mouse click opens a terminal link (primary button + Cmd on macOS, Ctrl elsewhere). */
export function opensTerminalLink(event: Pick<MouseEvent, "button" | "metaKey" | "ctrlKey">, isMac = MAC): boolean {
  return event.button === 0 && (isMac ? event.metaKey : event.ctrlKey);
}

/**
 * Cleans trailing sentence punctuation and wrapper delimiters from a candidate `http(s)://` match,
 * rejecting malformed percent-escapes, backslashes, control characters, and non-HTTP schemes.
 */
export function cleanPlainUrl(raw: string, before?: string): string | null {
  if (before && !/[\s([{<'"=:]/.test(before)) {
    return null;
  }
  let url = raw;
  // Strip trailing sentence punctuation while keeping URLs ending cleanly.
  while (url.length > 0 && /[.,;:!?'"`>]$/.test(url)) {
    url = url.slice(0, -1);
  }
  // Balance closing wrappers `)`, `]`, `}` when unmatched inside the URL (e.g. Markdown `(https://...)`).
  for (const [open, close] of [
    ["(", ")"],
    ["[", "]"],
    ["{", "}"],
  ] as const) {
    while (url.endsWith(close)) {
      const opens = url.split(open).length - 1;
      const closes = url.split(close).length - 1;
      if (closes > opens) {
        url = url.slice(0, -1);
      } else {
        break;
      }
    }
  }
  // Strip any newly exposed trailing sentence punctuation (e.g. `(https://example.com.)`).
  while (url.length > 0 && /[.,;:!?]$/.test(url)) {
    url = url.slice(0, -1);
  }
  if (before === "(" && raw.endsWith(")")) {
    const opens = url.split("(").length - 1;
    const closes = url.split(")").length - 1;
    if (opens !== closes) {
      return null;
    }
  }
  if (url.length === 0 || url.length > MAX_URL_CHARS) {
    return null;
  }
  if (url.includes("\\") || [...url].some((ch) => ch.charCodeAt(0) < 32 || ch.charCodeAt(0) === 127)) {
    return null;
  }
  if (/%(?![0-9a-f]{2})/i.test(url)) {
    return null;
  }
  try {
    const parsed = new URL(url);
    if ((parsed.protocol !== "http:" && parsed.protocol !== "https:") || !parsed.hostname) {
      return null;
    }
    return url;
  } catch {
    return null;
  }
}

function hasOsc8Hyperlink(cell: IBufferCell): boolean {
  const extended = (cell as IBufferCell & { extended?: { urlId?: number } }).extended;
  return typeof extended?.urlId === "number" && extended.urlId !== 0;
}

/** Shared OSC 8 and plain-URL link handler for a terminal instance. */
export function terminalLinkHandler(getElement: () => HTMLElement | undefined, onOpen: (url: string) => void): ILinkHandler {
  return {
    allowNonHttpProtocols: false,
    activate: (event, uri) => {
      if (opensTerminalLink(event)) {
        onOpen(uri);
      }
    },
    hover: (_event, uri) => {
      const el = getElement();
      if (el) {
        el.title = `${LINK_MODIFIER}+click to open ${uri}`;
      }
    },
    leave: () => {
      getElement()?.removeAttribute("title");
    },
  };
}

/**
 * Registers visible plain `http://` and `https://` links in an xterm.js buffer.
 * Soft-wrapped lines are joined so wrapped URLs highlight and open whole.
 */
export function plainWebLinks(terminal: Terminal, handler: Pick<ILinkHandler, "activate" | "hover" | "leave">): ILinkProvider {
  return {
    provideLinks(y, callback) {
      const buffer = terminal.buffer.active;
      let first = y - 1;
      let last = first;
      if (!buffer.getLine(first)) {
        callback(undefined);
        return;
      }
      const tooLong = () => (last - first + 1) * terminal.cols > MAX_LOGICAL_CELLS;
      while (first > 0 && buffer.getLine(first)?.isWrapped) {
        first -= 1;
        if (tooLong()) {
          callback(undefined);
          return;
        }
      }
      while (buffer.getLine(last + 1)?.isWrapped) {
        last += 1;
        if (tooLong()) {
          callback(undefined);
          return;
        }
      }

      let text = "";
      const places: Array<{ x: number; y: number }> = [];
      const cells: IBufferCell[] = [];
      for (let row = first; row <= last; row += 1) {
        const line = buffer.getLine(row);
        if (!line) {
          continue;
        }
        for (let x = 0; x < terminal.cols; x += 1) {
          const cell = line.getCell(x);
          if (!cell || cell.getWidth() === 0) {
            continue;
          }
          const chars = cell.getChars() || " ";
          for (let i = 0; i < chars.length; i += 1) {
            places.push({ x, y: row + 1 });
            cells.push(cell);
          }
          text += chars;
        }
      }

      // Skip box-drawing table lines where columns may split a wrapped line.
      if (/[│┃|]/u.test(text)) {
        callback(undefined);
        return;
      }

      const links: ILink[] = [];
      for (const match of text.matchAll(/https?:\/\/[^\s<>"`]+/gi)) {
        const start = match.index;
        const before = start > 0 ? text[start - 1] : undefined;
        const url = cleanPlainUrl(match[0], before);
        if (!url) {
          continue;
        }
        const end = start + url.length - 1;
        const from = places[start];
        const to = places[end];
        const endCell = cells[end];
        if (!from || !to || !endCell) {
          continue;
        }
        const lastColumn = to.x + endCell.getWidth() - 1;
        if (from.y > y || to.y < y) {
          continue;
        }
        const endLine = buffer.getLine(to.y - 1);
        const after = endLine ? endLine.translateToString(true, lastColumn + 1).trim() : "";
        if (!after && lastColumn >= terminal.cols - PLAIN_LINK_EDGE_COLUMNS && to.y === last + 1) {
          // Ambiguous right-edge ending on a non-wrapped row: skip unless the next row is blank.
          const nextLine = buffer.getLine(to.y);
          const nextStartsNonSpace = nextLine ? /^\S/.test(nextLine.translateToString(true)) : false;
          if (nextStartsNonSpace) {
            continue;
          }
        }
        if (cells.slice(start, end + 1).some((cell) => cell.isInvisible() || hasOsc8Hyperlink(cell))) {
          continue;
        }
        const range = { start: { x: from.x + 1, y: from.y }, end: { x: lastColumn + 1, y: to.y } };
        const entry: ILink = {
          range,
          text: url,
          decorations: { pointerCursor: true, underline: true },
          activate: (event, textValue) => handler.activate(event, textValue, range),
        };
        if (handler.hover) {
          const hover = handler.hover;
          entry.hover = (event, textValue) => hover(event, textValue, range);
        }
        if (handler.leave) {
          const leave = handler.leave;
          entry.leave = (event, textValue) => leave(event, textValue, range);
        }
        links.push(entry);
      }
      callback(links.length > 0 ? links : undefined);
    },
  };
}
