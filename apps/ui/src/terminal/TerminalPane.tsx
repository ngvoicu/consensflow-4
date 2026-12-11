import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import { useEffect, useRef, useState } from "react";
import type { Bridge } from "../host/bridge";
import { openExternalLink } from "../host/tauriShell";
import { attachTerminalFiles } from "./fileDrop";
import { MIN_COLS, MIN_ROWS, PaneSession, usableGrid } from "./paneSession";
import { plainWebLinks, terminalLinkHandler } from "./links";
import { drawDimWords, pageTheme, TERMINAL_FONT } from "./look";
import { sendOnlyThePersonsInput, sentInstead } from "./personsInput";

export interface TerminalPaneProps {
  bridge: Bridge;
  paneId: string;
  /** Counts up when the pane is to be shown afresh: after the host was lost, or fell behind. */
  since: number;
  /** Host identity for boot-aware incremental `since_seq` resume (`RM-06`). */
  hostId?: string | undefined;
  bootId?: string | undefined;
  /** Enables bounded ordered input pipelining (`maxInFlight = 8`) for WAN remote panes (`RM-06`). */
  isRemote?: boolean | undefined;
  /** Input that did not go into the pane, and why. Told only of the pane shown now. */
  onNotSent?: ((why: string) => void) | undefined;
  /** Input that went into the pane after anything given up before it. Told only of the pane shown now. */
  onSent?: (() => void) | undefined;
  /** Called when the pane exits (used by ephemeral login terminals, `RM-08`). */
  onExited?: ((exitCode: number | null) => void) | undefined;
}

/** What keeping one on the live prompt needs of a terminal. */
export interface PinnableTerminal {
  readonly buffer: { readonly active: { readonly viewportY: number; readonly baseY: number } };
  write(data: string | Uint8Array, callback?: () => void): void;
  reset(): void;
  scrollToBottom(): void;
}

/**
 * Keeps one reading the live prompt on it when the terminal is refitted while xterm.js still
 * holds writes it has not drawn. Where one stood is taken when a run of writes begins and
 * holds until the last of them is drawn: a refit in between goes by it, not by a viewport
 * read part way through the drawing, and the last write puts one back on the prompt if a
 * refit moved it. Without a refit xterm.js keeps to the bottom by itself, and one who
 * scrolls up while the writes are drawn is left where they scrolled to.
 */
export function bottomPin(terminal: PinnableTerminal, ended: () => boolean) {
  const isAtBottom = () => terminal.buffer.active.viewportY >= terminal.buffer.active.baseY;
  /** Counts up with each write and each reset: only the latest write's callback acts. */
  let writeSeq = 0;
  /** Whether one was at the bottom when the queued writes began; `null` with none queued. */
  let pendingAtBottom: boolean | null = null;
  let refitWhilePending = false;
  return {
    write(data: Uint8Array) {
      const seq = ++writeSeq;
      if (pendingAtBottom === null) {
        pendingAtBottom = isAtBottom();
      }
      terminal.write(data, () => {
        if (ended() || seq !== writeSeq) {
          return;
        }
        const putBack = pendingAtBottom === true && refitWhilePending;
        pendingAtBottom = null;
        refitWhilePending = false;
        if (putBack) {
          terminal.scrollToBottom();
        }
      });
    },
    reset() {
      // Callbacks of writes queued before the reset still run; they find a later `writeSeq`.
      writeSeq += 1;
      pendingAtBottom = null;
      refitWhilePending = false;
      terminal.reset();
    },
    /** Refits with `fit`: one reading the live prompt stays on it; one scrolled up stays put. */
    refit(fit: () => void) {
      const wasAtBottom = pendingAtBottom ?? isAtBottom();
      if (pendingAtBottom !== null) {
        refitWhilePending = true;
      }
      fit();
      if (wasAtBottom) {
        terminal.scrollToBottom();
      }
    },
  };
}

/**
 * One of the host's panes as a terminal in the window. The terminal shows what the pane
 * writes and sends what the person types; it answers none of the program's questions.
 */
export function TerminalPane({ bridge, paneId, since, hostId, bootId, isRemote, onNotSent, onSent, onExited }: TerminalPaneProps) {
  const holder = useRef<HTMLDivElement>(null);
  const [dropping, setDropping] = useState(false);
  const remote = useRef(isRemote);
  remote.current = isRemote;
  const session = useRef<PaneSession | null>(null);
  const mountedSince = useRef<number>(since);
  const notSent = useRef(onNotSent);
  notSent.current = onNotSent;
  const sentOk = useRef(onSent);
  sentOk.current = onSent;
  // The pane shown now, set in the same render as the callbacks above: a write to a pane no
  // longer shown that fails or lands after the terminal moved on is not this pane's to tell.
  const shownPane = useRef(paneId);
  shownPane.current = paneId;
  const exitedRef = useRef(onExited);
  exitedRef.current = onExited;

  useEffect(() => {
    const element = holder.current;
    if (!element) {
      return;
    }
    const colours = pageTheme(element.ownerDocument);
    let terminalRef: Terminal | undefined;
    const link = terminalLinkHandler(
      () => terminalRef?.element,
      (url) => {
        void openExternalLink(url).then((why) => {
          if (why && shownPane.current === paneId) {
            notSent.current?.(why);
          }
        });
      },
    );
    const terminal = new Terminal({
      // The system's own monospace: a program's drawing needs its cell widths and box glyphs.
      fontFamily: TERMINAL_FONT,
      fontSize: 12,
      lineHeight: 1.16,
      linkHandler: link,
      theme: colours,
      // A program's words, in any colour on any background it asks for, are drawn at 4.5 to 1
      // at least: the palette is bright for words on the well, which no colour can be and
      // still be dark enough under light words. Dim words are the page's (`drawDimWords`).
      minimumContrastRatio: 4.5,
      cursorBlink: true,
      cursorStyle: "bar",
      scrollback: 10000,
      macOptionIsMeta: true,
    });
    terminalRef = terminal;
    const webLinks = terminal.registerLinkProvider(plainWebLinks(terminal, link));
    // Before anything is written into it: a pane's history is full of old questions.
    sendOnlyThePersonsInput(terminal);
    const fit = new FitAddon();
    terminal.loadAddon(fit);
    terminal.open(element);
    drawDimWords(element.ownerDocument, colours);

    let ended = false;
    let sized = "";
    const pin = bottomPin(terminal, () => ended);
    /** Fits the terminal to its box, when the box holds a usable grid of at least 20 × 4. */
    const fitOnly = () => {
      if (ended || element.clientWidth === 0 || element.clientHeight === 0) {
        return false;
      }
      const proposed = fit.proposeDimensions();
      if (!usableGrid(proposed)) {
        return false;
      }
      if (proposed.cols !== terminal.cols || proposed.rows !== terminal.rows) {
        pin.refit(() => fit.fit());
      }
      return true;
    };

    const shown = new PaneSession({
      bridge,
      paneId,
      hostId,
      bootId,
      maxInFlight: isRemote ? 8 : 1,
      screen: {
        write: (data) => pin.write(data),
        reset: () => pin.reset(),
        // A terminal with no usable box of its own (hidden, or squeezed below 20 × 4) takes
        // the pane's size, so its history is not wrapped into a grid it was never drawn for.
        size: (cols, rows) => {
          if (!fitOnly() && (terminal.cols !== cols || terminal.rows !== rows)) {
            terminal.resize(cols, rows);
          }
        },
      },
      onNotSent: (why) => {
        if (shownPane.current === paneId) notSent.current?.(why);
      },
      onSent: () => {
        if (shownPane.current === paneId) sentOk.current?.();
      },
      onExited: (code) => exitedRef.current?.(code),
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
    const detachFiles = attachTerminalFiles(element, terminal, {
      isRemote: () => remote.current === true,
      notSent: (why) => {
        if (shownPane.current === paneId) notSent.current?.(why);
      },
      setHovered: setDropping,
    });

    const sendSize = () => {
      if (ended || element.clientWidth === 0 || element.clientHeight === 0) {
        return;
      }
      // Never send degenerate PTY sizes below 20 × 4 (`A2-14`, `#18`).
      if (terminal.cols < MIN_COLS || terminal.rows < MIN_ROWS) {
        return;
      }
      const size = `${terminal.cols}x${terminal.rows}`;
      if (size !== sized) {
        sized = size;
        void shown.resize(terminal.cols, terminal.rows).catch(() => undefined);
      }
    };
    const fitToBox = () => {
      if (fitOnly()) {
        sendSize();
      }
    };
    // Fit BEFORE attach so replay renders directly into the real container dimensions (`ARCH-27`).
    fitOnly();
    mountedSince.current = since;
    shown
      .attach()
      .then(sendSize)
      .catch((error: unknown) => {
        if (!ended) {
          terminal.write(`\r\n[this terminal cannot be shown: ${error instanceof Error ? error.message : String(error)}]\r\n`);
        }
      });
    let waiting: ReturnType<typeof setTimeout> | undefined;
    let hidden = element.clientWidth === 0 || element.clientHeight === 0;
    const observer = new ResizeObserver(() => {
      clearTimeout(waiting);
      const wasHidden = hidden;
      hidden = element.clientWidth === 0 || element.clientHeight === 0;
      if (wasHidden && !hidden) {
        // A pane just shown is fitted at once: it never flashes at the size it had hidden.
        fitToBox();
        return;
      }
      waiting = setTimeout(fitToBox, 80);
    });
    observer.observe(element);

    return () => {
      ended = true;
      clearTimeout(waiting);
      observer.disconnect();
      detachFiles();
      typed.dispose();
      typedBytes.dispose();
      webLinks.dispose();
      session.current = null;
      void shown.detach().catch(() => undefined);
      terminal.dispose();
    };
    // Mount once per `(bridge, paneId)`; `since` changes trigger incremental resync below (`ARCH-27`).
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [bridge, paneId]);

  useEffect(() => {
    if (mountedSince.current === since) {
      return;
    }
    mountedSince.current = since;
    void session.current?.resyncFor(hostId, bootId).catch(() => undefined);
  }, [since, hostId, bootId]);

  return (
    <div className="terminal-wrap">
      <div ref={holder} className="terminal-host" data-drop={dropping ? "over" : undefined} />
    </div>
  );
}
