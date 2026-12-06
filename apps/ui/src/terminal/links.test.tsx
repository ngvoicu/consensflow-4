// @vitest-environment jsdom
// Safe clickable web links in terminals (OSC 8 + plain wrapped URLs) and document views.

import { Terminal as HeadlessTerminal } from "@xterm/headless";
import type { ILink, Terminal } from "@xterm/xterm";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { LinkifiedText } from "../app/markdown";
import { cleanPlainUrl, opensTerminalLink, plainWebLinks, terminalLinkHandler } from "./links";

function write(term: HeadlessTerminal, data: string): Promise<void> {
  return new Promise((resolve) => term.write(data, resolve));
}

function provide(term: HeadlessTerminal, y: number, onOpen: (url: string) => void = () => undefined): Promise<ILink[] | undefined> {
  const handler = terminalLinkHandler(() => undefined, onOpen);
  const provider = plainWebLinks(term as unknown as Terminal, handler);
  return new Promise((resolve) => provider.provideLinks(y, (links) => resolve(links)));
}

describe("opensTerminalLink", () => {
  it("requires Cmd+click on macOS and Ctrl+click elsewhere", () => {
    expect(opensTerminalLink({ button: 0, metaKey: true, ctrlKey: false }, true)).toBe(true);
    expect(opensTerminalLink({ button: 0, metaKey: false, ctrlKey: true }, true)).toBe(false);
    expect(opensTerminalLink({ button: 0, metaKey: false, ctrlKey: false }, true)).toBe(false);
    expect(opensTerminalLink({ button: 2, metaKey: true, ctrlKey: false }, true)).toBe(false);

    expect(opensTerminalLink({ button: 0, metaKey: false, ctrlKey: true }, false)).toBe(true);
    expect(opensTerminalLink({ button: 0, metaKey: true, ctrlKey: false }, false)).toBe(false);
  });
});

describe("cleanPlainUrl", () => {
  it("cleans sentence punctuation and wrapper parens while keeping balanced parens", () => {
    expect(cleanPlainUrl("https://example.com/docs.")).toBe("https://example.com/docs");
    expect(cleanPlainUrl("https://example.com/docs),", "(")).toBe("https://example.com/docs");
    expect(cleanPlainUrl("https://en.wikipedia.org/wiki/Rust_(programming_language)")).toBe(
      "https://en.wikipedia.org/wiki/Rust_(programming_language)",
    );
    expect(cleanPlainUrl("http://localhost:5173/board?a=1&b=2#top")).toBe("http://localhost:5173/board?a=1&b=2#top");
  });

  it("rejects embedded words, invalid percent escapes, backslashes, and non-http schemes", () => {
    expect(cleanPlainUrl("https://example.com", "x")).toBeNull();
    expect(cleanPlainUrl("https://example.com/%ZZ")).toBeNull();
    expect(cleanPlainUrl("https://example.com/a\\b")).toBeNull();
    expect(cleanPlainUrl("file:///etc/passwd")).toBeNull();
    expect(cleanPlainUrl("javascript:alert(1)")).toBeNull();
  });
});

describe("plainWebLinks", () => {
  it("detects plain URLs including soft-wrapped ones and skips box-drawing tables", async () => {
    const term = new HeadlessTerminal({ cols: 30, rows: 10, allowProposedApi: true });
    await write(term, "Open https://example.com/very/long/path/here ok\r\n");
    await write(term, "│ https://table.example.com │\r\n");

    const row1 = await provide(term, 1);
    const row2 = await provide(term, 2);
    expect(row1?.map((l) => l.text)).toEqual(["https://example.com/very/long/path/here"]);
    expect(row2?.map((l) => l.text)).toEqual(["https://example.com/very/long/path/here"]);
    expect(row1?.[0]?.range.start).toEqual({ x: 6, y: 1 });
    expect(row1?.[0]?.range.end.y).toBe(2);

    const row3 = await provide(term, 3);
    expect(row3).toBeUndefined();
    term.dispose();
  });

  it("skips cells owned by OSC 8 hyperlinks", async () => {
    const term = new HeadlessTerminal({ cols: 60, rows: 5, allowProposedApi: true });
    await write(term, "\x1b]8;;https://hidden.example.com\x1b\\https://shown.example.com\x1b]8;;\x1b\\\r\n");
    const row1 = await provide(term, 1);
    expect(row1).toBeUndefined();
    term.dispose();
  });
});

describe("LinkifiedText", () => {
  it("linkifies bare http(s) URLs while preserving exact visible text", () => {
    const html = renderToStaticMarkup(<LinkifiedText text="See (https://example.com/a?x=1&y=2) and http://localhost:3000." />);
    const doc = new DOMParser().parseFromString(`<!doctype html><body>${html}</body>`, "text/html");
    const anchors = [...doc.querySelectorAll("a.md-link")];
    expect(anchors.map((a) => a.getAttribute("href"))).toEqual([
      "https://example.com/a?x=1&y=2",
      "http://localhost:3000/",
    ]);
    expect(doc.body.textContent).toBe("See (https://example.com/a?x=1&y=2) and http://localhost:3000.");
  });
});
