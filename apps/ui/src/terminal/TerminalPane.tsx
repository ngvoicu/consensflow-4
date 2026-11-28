import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import { useEffect, useRef } from "react";
import type { Bridge } from "../host/bridge";
import { PaneSession } from "./paneSession";
import { sendOnlyThePersonsInput, sentInstead } from "./personsInput";

const THEME = {
  background: "#09090b",
  foreground: "#e4e4e7",
  cursor: "#a5b4fc",
  cursorAccent: "#09090b",
  selectionBackground: "#3730a3",
  black: "#18181b",
  red: "#f87171",
  green: "#4ade80",
  yellow: "#fbbf24",
  blue: "#93c5fd",
  magenta: "#c4b5fd",
  cyan: "#67e8f9",
  white: "#d4d4d8",
  brightBlack: "#71717a",
  brightRed: "#fca5a5",
  brightGreen: "#86efac",
  brightYellow: "#fde68a",
  brightBlue: "#bfdbfe",
  brightMagenta: "#ddd6fe",
  brightCyan: "#a5f3fc",
  brightWhite: "#fafafa",
};

export interface TerminalPaneProps {
  bridge: Bridge;
  paneId: string;
  /** Counts up when the pane is to be shown afresh: after the host was lost, or fell behind. */
  since: number;
  /** A pane that is only looked at: nothing typed here goes into it. */
  readOnly: boolean;
  /** Input that did not go into the pane, and why. */
  onNotSent?: (why: string) => void;
}

/**
 * One of the host's panes as a terminal in the window. The terminal shows what the pane
 * writes and sends what the person types; it answers none of the program's questions.
 */
export function TerminalPane({ bridge, paneId, since, readOnly, onNotSent }: TerminalPaneProps) {
  const holder = useRef<HTMLDivElement>(null);
  const session = useRef<PaneSession | null>(null);
  const notSent = useRef(onNotSent);
  notSent.current = onNotSent;
  const lookOnly = useRef(readOnly);
  lookOnly.current = readOnly;

  useEffect(() => {
    const element = holder.current;
    if (!element) {
      return;
    }
    const terminal = new Terminal({
      fontFamily: '"Geist Mono", ui-monospace, "SF Mono", Menlo, monospace',
      fontSize: 13,
      lineHeight: 1.25,
      theme: THEME,
      cursorBlink: true,
      scrollback: 10000,
      macOptionIsMeta: true,
    });
    // Before anything is written into it: a pane's history is full of old questions.
    sendOnlyThePersonsInput(terminal);
    const fit = new FitAddon();
    terminal.loadAddon(fit);
    terminal.open(element);

    const shown = new PaneSession({
      bridge,
      paneId,
      screen: {
        write: (data) => terminal.write(data),
        reset: () => terminal.reset(),
      },
      readOnly: lookOnly.current,
      onNotSent: (why) => notSent.current?.(why),
    });
    session.current = shown;

    // Each thing the terminal gives is one key, one paste or one move of the mouse: it goes
    // into the pane as that one piece.
    const text = new TextEncoder();
    const typed = terminal.onData((data) => shown.typed(text.encode(data)));
    // Shift+Enter is a new line in what is being written. It goes as one piece of the
    // person's input, like any key, and xterm.js is told not to send its own for it.
    terminal.attachCustomKeyEventHandler((event) => {
      const instead = sentInstead(event);
      if (instead !== null) {
        terminal.input(instead, true);
        return false;
      }
      // The key's other events (press, up) are not sent as an Enter either.
      return !(event.key === "Enter" && event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey);
    });
    const typedBytes = terminal.onBinary((data) =>
      shown.typed(Uint8Array.from(data, (char) => char.charCodeAt(0) & 0xff)),
    );

    let ended = false;
    let sized = "";
    const fitToBox = () => {
      if (ended || element.clientWidth === 0 || element.clientHeight === 0) {
        return;
      }
      fit.fit();
      const size = `${terminal.cols}x${terminal.rows}`;
      if (size !== sized) {
        sized = size;
        void shown.resize(terminal.cols, terminal.rows).catch(() => undefined);
      }
    };
    shown
      .attach()
      .then(fitToBox)
      .catch((error: unknown) => {
        terminal.write(`\r\n[this terminal cannot be shown: ${error instanceof Error ? error.message : String(error)}]\r\n`);
      });
    let waiting: ReturnType<typeof setTimeout> | undefined;
    const observer = new ResizeObserver(() => {
      clearTimeout(waiting);
      waiting = setTimeout(fitToBox, 80);
    });
    observer.observe(element);

    return () => {
      ended = true;
      clearTimeout(waiting);
      observer.disconnect();
      typed.dispose();
      typedBytes.dispose();
      session.current = null;
      void shown.detach().catch(() => undefined);
      terminal.dispose();
    };
  }, [bridge, paneId, since]);

  useEffect(() => {
    if (session.current) {
      session.current.readOnly = readOnly;
    }
  }, [readOnly]);

  return <div ref={holder} className="terminal-holder h-full w-full overflow-hidden" />;
}
