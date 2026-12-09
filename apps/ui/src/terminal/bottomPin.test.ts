// @vitest-environment jsdom
import { Terminal as HeadlessTerminal } from "@xterm/headless";
import { describe, expect, it } from "vitest";
import { bottomPin, type PinnableTerminal } from "./TerminalPane";

/**
 * A terminal that holds each write until `draw` is called, as xterm.js does: what it holds is
 * drawn later, and its callback runs only then.
 */
function slowTerminal(at: { viewportY: number; baseY: number }) {
  const held: { data: Uint8Array; done: () => void }[] = [];
  const calls: string[] = [];
  const terminal: PinnableTerminal = {
    buffer: { active: at },
    write: (data, done) => {
      held.push({ data: data as Uint8Array, done: done ?? (() => undefined) });
    },
    reset: () => {
      calls.push("reset");
      at.viewportY = 0;
      at.baseY = 0;
    },
    scrollToBottom: () => {
      calls.push("scrollToBottom");
      at.viewportY = at.baseY;
    },
  };
  /** Draws the oldest held write, leaving the viewport and the bottom where `after` puts them. */
  const draw = (after: { viewportY: number; baseY: number }) => {
    const next = held.shift();
    if (!next) throw new Error("nothing held");
    at.viewportY = after.viewportY;
    at.baseY = after.baseY;
    next.done();
  };
  const scrolls = () => calls.filter((call) => call === "scrollToBottom").length;
  return { terminal, at, draw, calls, scrolls };
}

const bytes = (text: string) => new TextEncoder().encode(text);
const live = () => false;

describe("one reading the live prompt, while writes are still held", () => {
  it("is put back on it when a refit lands before the write is drawn", () => {
    const { terminal, at, draw, scrolls } = slowTerminal({ viewportY: 0, baseY: 0 });
    const pin = bottomPin(terminal, live);
    pin.write(bytes("a pane's whole history"));
    // Part way through the drawing the viewport reads off the bottom; the refit goes by where
    // one stood when the write began, not by that read, and its reflow moves one up again.
    at.viewportY = 25;
    at.baseY = 40;
    pin.refit(() => {
      at.viewportY = 30;
      at.baseY = 50;
    });
    expect(scrolls()).toBe(1);
    // The rest lands with the viewport left behind by the reflow.
    draw({ viewportY: 70, baseY: 80 });
    expect(scrolls()).toBe(2);
    expect(at.viewportY).toBe(at.baseY);
  });

  it("is put back once, by the last of several writes, and not by a write a reset dropped", () => {
    const { terminal, at, draw, calls, scrolls } = slowTerminal({ viewportY: 0, baseY: 0 });
    const pin = bottomPin(terminal, live);
    pin.write(bytes("one"));
    pin.write(bytes("two"));
    pin.refit(() => {
      at.viewportY = 3;
      at.baseY = 9;
    });
    pin.write(bytes("three"));
    expect(scrolls()).toBe(1);
    draw({ viewportY: 4, baseY: 12 });
    draw({ viewportY: 5, baseY: 15 });
    expect(scrolls()).toBe(1);
    draw({ viewportY: 6, baseY: 18 });
    expect(scrolls()).toBe(2);
    expect(at.viewportY).toBe(18);

    // A refit and a reset while a write is still held: its callback, still run, does nothing.
    pin.write(bytes("before the reset"));
    pin.refit(() => {
      at.viewportY = 10;
      at.baseY = 30;
    });
    pin.reset();
    draw({ viewportY: 0, baseY: 20 });
    expect(calls.slice(-2)).toEqual(["scrollToBottom", "reset"]);
    expect(scrolls()).toBe(3);
    expect(at.viewportY).toBe(0);
  });

  it("leaves one who scrolled up before the writes began where they are", () => {
    const { terminal, at, draw, scrolls } = slowTerminal({ viewportY: 10, baseY: 50 });
    const pin = bottomPin(terminal, live);
    pin.write(bytes("more output"));
    // Drawn far enough that the viewport, read now, would say the bottom.
    at.viewportY = 60;
    at.baseY = 60;
    pin.refit(() => {
      at.viewportY = 12;
      at.baseY = 70;
    });
    draw({ viewportY: 12, baseY: 80 });
    expect(scrolls()).toBe(0);
    expect(at.viewportY).toBe(12);
  });

  it("leaves one who scrolls up while the writes are drawn where they are, when nothing was refitted", () => {
    const { terminal, at, draw, scrolls } = slowTerminal({ viewportY: 0, baseY: 0 });
    const pin = bottomPin(terminal, live);
    pin.write(bytes("one"));
    pin.write(bytes("two"));
    draw({ viewportY: 40, baseY: 40 });
    // The person scrolls up to read.
    at.viewportY = 15;
    draw({ viewportY: 15, baseY: 60 });
    expect(scrolls()).toBe(0);
    expect(at.viewportY).toBe(15);
  });

  it("does nothing once the terminal has ended", () => {
    const { terminal, at, draw, scrolls } = slowTerminal({ viewportY: 0, baseY: 0 });
    let ended = false;
    const pin = bottomPin(terminal, () => ended);
    pin.write(bytes("last words"));
    pin.refit(() => {
      at.viewportY = 2;
      at.baseY = 8;
    });
    ended = true;
    draw({ viewportY: 2, baseY: 9 });
    expect(scrolls()).toBe(1);
  });
});

describe("xterm.js, with no refit", () => {
  it("keeps one at the bottom through a long write by itself, so the pin need not", async () => {
    const terminal = new HeadlessTerminal({ cols: 80, rows: 24, scrollback: 10000, allowProposedApi: true });
    let scrolled = 0;
    const counted: PinnableTerminal = {
      buffer: terminal.buffer,
      write: (data, done) => terminal.write(data, done),
      reset: () => terminal.reset(),
      scrollToBottom: () => {
        scrolled += 1;
        terminal.scrollToBottom();
      },
    };
    const pin = bottomPin(counted, live);
    const history = Array.from({ length: 3000 }, (_, at) => `line ${at}\r\n`).join("");
    const drawn = new Promise<{ viewportY: number; baseY: number }>((done) => {
      pin.write(bytes(history));
      // Runs after the pin's own callback: where xterm.js left the viewport once all is drawn.
      terminal.write("", () => done({ viewportY: terminal.buffer.active.viewportY, baseY: terminal.buffer.active.baseY }));
    });
    const at = await drawn;
    expect(at.baseY).toBeGreaterThan(2900);
    expect(at.viewportY).toBe(at.baseY);
    expect(scrolled).toBe(0);
    terminal.dispose();
  });
});
