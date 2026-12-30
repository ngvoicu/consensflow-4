import { type ClipboardEvent, type KeyboardEvent, type PointerEvent, useEffect, useId, useRef, useState } from "react";
import type { BrowserViewerInputEvent } from "../../bindings/BrowserViewerInputEvent";
import type { HostEvent } from "../../bindings/HostEvent";
import type { Bridge } from "../../host/bridge";
import { Dialog } from "../parts";
import "../../styles/capabilities.css";

type Frame = Extract<HostEvent, { event: "browserViewerFrame" }>;
interface Point {
  x: number;
  y: number;
}

/** `mouseButton.button`, numbered as `MouseEvent.button` is. Other buttons are not sent. */
export const VIEWER_BUTTONS = { left: 0, middle: 1, right: 2 } as const;
/** The bits of `key.modifiers`. The modifier keys themselves are not sent: they travel only in these. */
export const VIEWER_MODIFIERS = { shift: 1, control: 2, alt: 4, meta: 8 } as const;

/** Keys that only change what other keys mean. */
const MODIFIER_KEYS: ReadonlySet<string> = new Set(["Shift", "Control", "Alt", "Meta", "AltGraph", "CapsLock", "NumLock", "ScrollLock", "Fn"]);
const BUTTONS: ReadonlySet<number> = new Set(Object.values(VIEWER_BUTTONS));
/** Pointer moves and wheel turns are gathered, and sent at most once in this long. */
const PACE_MS = 40;
/**
 * The host turns each wheel event into one notch on the remote side, whatever its size. A turn
 * is therefore sent as one event for each of these many pixels, about what a notch scrolls in
 * the remote browser, so that a page moves there as far as the same turn would move one here.
 */
const NOTCH_PX = 53;
/** A wheel turn told in lines, in pixels: three lines to a notch. */
const LINE_PX = NOTCH_PX / 3;
/** The host types at most this many characters of one text event: a longer paste is sent in parts. */
const TEXT_MAX = 512;
/** The remote screen asked for: the room the modal has for it, no smaller than a sign-in page needs. */
const SCREEN = { width: [800, 1920], height: [600, 1200] } as const;

const within = (value: number, [least, most]: readonly [number, number]) => Math.min(most, Math.max(least, Math.round(value)));
const wordsOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

function modifiersOf(event: { shiftKey: boolean; ctrlKey: boolean; altKey: boolean; metaKey: boolean }): number {
  return (
    (event.shiftKey ? VIEWER_MODIFIERS.shift : 0) |
    (event.ctrlKey ? VIEWER_MODIFIERS.control : 0) |
    (event.altKey ? VIEWER_MODIFIERS.alt : 0) |
    (event.metaKey ? VIEWER_MODIFIERS.meta : 0)
  );
}

/**
 * How a key press goes to the remote browser: as the character it types, as a named key, or
 * not at all. Escape belongs to the modal, a modifier travels with the next key, and the paste
 * shortcut is left to the paste that follows it, which carries the text.
 */
function keyKind(event: KeyboardEvent): "text" | "key" | null {
  const { key } = event;
  if (key === "Escape" || key === "Process" || key === "Dead" || key === "Unidentified" || event.nativeEvent.isComposing || MODIFIER_KEYS.has(key)) {
    return null;
  }
  if ([...key].length !== 1) {
    return "key";
  }
  // AltGr reads as Control with Alt, and types a character all the same.
  if ((!event.ctrlKey && !event.metaKey) || event.getModifierState("AltGraph")) {
    return "text";
  }
  return key.toLowerCase() === "v" ? null : "key";
}

/**
 * The owner's own view of the CF4 browser on a host with no screen, to set it up, answer Chrome
 * and sign in by hand: the host's frames drawn as they come, and the pointer and keys over them
 * sent back. Both travel on ConsensFlow's one authenticated connection to the host, to this window
 * and no further. Whoever draws it keeps it for as long as the browser runs, whatever its state.
 *
 * It starts a viewer when it is shown and stops it when it goes, however it goes: by Escape,
 * by its one button, by a click outside, or with the page that drew it. That ends the view only:
 * the browser stays open. Escape is so never sent to it: it is the way out by keyboard.
 */
export function BrowserViewerModal({
  bridge,
  hostLabel,
  onClose,
  onStopped,
}: {
  bridge: Bridge;
  /** "Local", or the remote machine's name. */
  hostLabel: string;
  onClose: () => void;
  /** Told when the host has answered the stop. */
  onStopped?: (() => void) | undefined;
}) {
  const titleId = useId();
  const hintId = useId();
  const [phase, setPhase] = useState<"starting" | "live" | "failed">("starting");
  const [problem, setProblem] = useState<string | null>(null);
  /** The remote screen's size as the host said it when the viewer started. */
  const [screen, setScreen] = useState<{ width: number; height: number } | null>(null);
  const [frame, setFrame] = useState<Frame | null>(null);

  const stage = useRef<HTMLDivElement>(null);
  const surface = useRef<HTMLDivElement>(null);
  const exit = useRef<HTMLButtonElement>(null);
  const image = useRef<HTMLImageElement>(null);
  /** The viewer the host is running for this modal, until it is told to stop. */
  const viewer = useRef<string | null>(null);
  const closed = useRef(false);
  /** Moves and wheel turns held back for the next send. A wheel's `dx` and `dy` count notches. */
  const held = useRef<{ timer: number | null; move: Point | null; wheel: (Point & { dx: number; dy: number }) | null }>({ timer: null, move: null, wheel: null });
  /** The part of a wheel turn smaller than a notch, in pixels, kept for the next one. */
  const fraction = useRef({ dx: 0, dy: 0 });
  /** What is held down on the remote side: let go there when the keyboard or pointer leaves here. */
  const buttons = useRef(new Map<number, Point>());
  const keys = useRef(new Set<string>());
  const latest = useRef({ screen, onStopped });
  latest.current = { screen, onStopped };

  const stop = (id: string) => {
    void bridge
      .request({ op: "browserViewerStop", viewer_id: id })
      .catch(() => undefined)
      .then(() => latest.current.onStopped?.());
  };
  /** Stops the viewer once: what asks a second time finds none. */
  const stopViewer = () => {
    const id = viewer.current;
    viewer.current = null;
    if (id !== null) {
      stop(id);
    }
  };

  useEffect(() => {
    let alive = true;
    let named = false;
    let seq = -1;
    /** The newest frame that came before the host had named the viewer: drawn if it is this viewer's. */
    let early: Frame | null = null;
    // Listened for before the viewer is asked for: a page that stands still is drawn once.
    const off = bridge.onEvent((event) => {
      if (event.event !== "browserViewerFrame") {
        return;
      }
      if (!named) {
        early = event;
      } else if (event.viewer_id === viewer.current && event.seq > seq) {
        seq = event.seq;
        setFrame(event);
      }
    });
    const failed = (why: string) => {
      named = true;
      if (alive) {
        setProblem(why);
        setPhase("failed");
      }
    };
    const room = stage.current;
    const size = room && room.clientWidth > 0 && room.clientHeight > 0 ? { cols: within(room.clientWidth, SCREEN.width), rows: within(room.clientHeight, SCREEN.height) } : {};
    // Asked for one turn later, and only by a modal still there: where React runs an effect twice
    // to try it (StrictMode), the first run is over by then, and no second viewer is started.
    void Promise.resolve()
      .then(() => (alive ? bridge.request({ op: "browserViewerStart", ...size }) : null))
      .then(
        (answer) => {
          if (answer === null) {
            return;
          }
          if (answer.kind !== "browserViewer") {
            failed(answer.kind === "error" ? answer.message : `the host answered ${answer.kind}`);
            return;
          }
          const { viewerId, width, height } = answer.session;
          if (!alive) {
            // Started for a modal that has gone meanwhile.
            stop(viewerId);
            return;
          }
          named = true;
          viewer.current = viewerId;
          setScreen({ width, height });
          setPhase("live");
          if (early?.viewer_id === viewerId) {
            seq = early.seq;
            setFrame(early);
          }
          early = null;
        },
        (error) => failed(wordsOf(error)),
      );
    const waiting = held.current;
    return () => {
      alive = false;
      off();
      if (waiting.timer !== null) {
        window.clearTimeout(waiting.timer);
        waiting.timer = null;
      }
      stopViewer();
    };
    // `stop` and `stopViewer` reach the host through the same `bridge` this runs for.
  }, [bridge]);

  const running = phase !== "failed";
  // The keys go to the remote browser from the start, and to the way out when no viewer runs.
  useEffect(() => {
    (running ? surface : exit).current?.focus();
  }, [running]);

  const finish = () => {
    if (closed.current) {
      return;
    }
    closed.current = true;
    stopViewer();
    onClose();
  };

  const send = (event: BrowserViewerInputEvent) => {
    const id = viewer.current;
    if (id === null) {
      return;
    }
    bridge.request({ op: "browserViewerInput", viewer_id: id, event }).then(
      (answer) => {
        if (answer.kind === "error") {
          setProblem(answer.message);
        }
      },
      (error) => setProblem(wordsOf(error)),
    );
  };

  /** Sends what was held back: the wheel as it turned, then where the pointer came to rest. */
  const flush = () => {
    const { move, wheel } = held.current;
    held.current.move = null;
    held.current.wheel = null;
    if (wheel) {
      const notch = (count: number, nth: number) => (Math.abs(count) >= nth ? Math.sign(count) * NOTCH_PX : 0);
      for (let nth = 1; nth <= Math.max(Math.abs(wheel.dx), Math.abs(wheel.dy)); nth += 1) {
        send({ kind: "wheel", x: wheel.x, y: wheel.y, dx: notch(wheel.dx, nth), dy: notch(wheel.dy, nth) });
      }
    }
    if (move) {
      send({ kind: "mouseMove", ...move });
    }
  };
  /** The first move or wheel turn goes at once, and those that follow it within `PACE_MS` go together. */
  const paced = () => {
    const waiting = held.current;
    if (waiting.timer !== null) {
      return;
    }
    flush();
    waiting.timer = window.setTimeout(() => {
      waiting.timer = null;
      if (waiting.move || waiting.wheel) {
        paced();
      }
    }, PACE_MS);
  };

  /**
   * Where on the remote screen a place in the window is: whole pixels of that screen, kept inside
   * it. The screen's own size counts, not the picture's: the host sends a frame smaller than the
   * screen when a full one would be too large.
   */
  const pointAt = (at: { clientX: number; clientY: number }): Point | null => {
    const remote = latest.current.screen;
    const box = image.current?.getBoundingClientRect();
    if (!remote || !box || box.width <= 0 || box.height <= 0) {
      return null;
    }
    const scaled = (place: number, from: number, length: number, pixels: number) => Math.min(pixels - 1, Math.max(0, Math.floor(((place - from) / length) * pixels)));
    return { x: scaled(at.clientX, box.left, box.width, remote.width), y: scaled(at.clientY, box.top, box.height, remote.height) };
  };

  const press = (event: PointerEvent<HTMLImageElement>) => {
    const at = pointAt(event);
    if (!at || !BUTTONS.has(event.button)) {
      return;
    }
    // Its own defaults (selecting, dragging the picture, scrolling by the middle button) are not wanted here.
    event.preventDefault();
    surface.current?.focus();
    // The release is heard even when it happens outside the picture.
    event.currentTarget.setPointerCapture?.(event.pointerId);
    flush();
    buttons.current.set(event.button, at);
    send({ kind: "mouseButton", ...at, button: event.button, pressed: true });
  };
  const release = (event: PointerEvent<HTMLImageElement>) => {
    const from = buttons.current.get(event.button);
    if (from === undefined) {
      return;
    }
    buttons.current.delete(event.button);
    flush();
    send({ kind: "mouseButton", ...(pointAt(event) ?? from), button: event.button, pressed: false });
  };
  const move = (event: PointerEvent<HTMLImageElement>) => {
    const at = pointAt(event);
    if (at) {
      held.current.move = at;
      paced();
    }
  };
  /** Lets go, on the remote side, of every button and key still held there. */
  const releaseAll = () => {
    flush();
    for (const [button, at] of buttons.current) {
      send({ kind: "mouseButton", ...at, button, pressed: false });
    }
    buttons.current.clear();
    for (const key of keys.current) {
      send({ kind: "key", key, pressed: false, modifiers: 0 });
    }
    keys.current.clear();
  };

  const turn = (event: WheelEvent) => {
    const at = pointAt(event);
    if (!at) {
      return;
    }
    event.preventDefault();
    const unit = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? LINE_PX : event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? (latest.current.screen?.height ?? 1) : 1;
    const rest = fraction.current;
    rest.dx += event.deltaX * unit;
    rest.dy += event.deltaY * unit;
    const dx = Math.trunc(rest.dx / NOTCH_PX);
    const dy = Math.trunc(rest.dy / NOTCH_PX);
    if (dx === 0 && dy === 0) {
      return;
    }
    rest.dx -= dx * NOTCH_PX;
    rest.dy -= dy * NOTCH_PX;
    const before = held.current.wheel;
    held.current.wheel = { ...at, dx: (before?.dx ?? 0) + dx, dy: (before?.dy ?? 0) + dy };
    paced();
  };
  // A wheel turn can only be kept from scrolling the window by a listener that says it may be.
  const onWheel = useRef(turn);
  onWheel.current = turn;
  useEffect(() => {
    const at = surface.current;
    const listener = (event: WheelEvent) => onWheel.current(event);
    at?.addEventListener("wheel", listener, { passive: false });
    return () => at?.removeEventListener("wheel", listener);
  }, []);

  const keyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const kind = keyKind(event);
    if (kind === null) {
      return;
    }
    event.preventDefault();
    flush();
    if (kind === "text") {
      send({ kind: "text", text: event.key });
    } else {
      keys.current.add(event.key);
      send({ kind: "key", key: event.key, pressed: true, modifiers: modifiersOf(event) });
    }
  };
  const keyUp = (event: KeyboardEvent<HTMLDivElement>) => {
    if (keys.current.delete(event.key)) {
      event.preventDefault();
      send({ kind: "key", key: event.key, pressed: false, modifiers: modifiersOf(event) });
    }
  };
  const paste = (event: ClipboardEvent<HTMLDivElement>) => {
    // A line break is typed as Enter on the remote side: each one once, and none at the end,
    // where it would send off a form the owner only meant to fill.
    const text = [...event.clipboardData.getData("text/plain").replace(/\r\n?/g, "\n").replace(/\n+$/, "")];
    if (text.length > 0) {
      event.preventDefault();
      flush();
      for (let from = 0; from < text.length; from += TEXT_MAX) {
        send({ kind: "text", text: text.slice(from, from + TEXT_MAX).join("") });
      }
    }
  };

  /** "live" only once the remote screen is seen: a viewer that has sent no frame yet is waited for. */
  const showing = phase === "live" && !frame ? "waiting" : phase;
  return (
    <Dialog labelledBy={titleId} onClose={finish}>
      <div
        className="browser-viewer"
        data-phase={showing}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            // The way out by keyboard, wherever in the modal the keyboard is.
            event.preventDefault();
            event.stopPropagation();
            finish();
          }
        }}
      >
        <header className="browser-viewer-head">
          <div className="browser-viewer-title">
            <h2 id={titleId}>CF4 browser, remote view</h2>
            <span className="browser-host">Host: {hostLabel}</span>
            {screen ? (
              <span className="browser-viewer-size" title="The remote screen, in pixels">
                {screen.width} × {screen.height}
              </span>
            ) : null}
            <span className="browser-viewer-phase" role="status">
              {{ starting: "Starting…", waiting: "Waiting for the first frame…", live: "Live", failed: "Not running" }[showing]}
            </span>
          </div>
          <button ref={exit} type="button" className={running ? "danger-button" : "quiet-button"} onClick={finish}>
            {running ? "Stop viewer" : "Close"}
          </button>
        </header>

        {problem !== null ? (
          <p className="browser-viewer-problem" role="alert">
            {problem}
          </p>
        ) : null}

        <div className="browser-viewer-stage" ref={stage}>
          <div
            ref={surface}
            className="browser-viewer-surface"
            // Every key but Escape is the remote browser's while the keyboard is here. With no viewer
            // there is no browser to give them to, and the keyboard is not kept.
            role={running ? "application" : undefined}
            aria-label={running ? `CF4 browser on ${hostLabel}` : undefined}
            aria-describedby={running ? hintId : undefined}
            tabIndex={running ? 0 : undefined}
            onKeyDown={keyDown}
            onKeyUp={keyUp}
            onPaste={paste}
            onBlur={releaseAll}
            onContextMenu={(event) => event.preventDefault()}
          >
            {frame && screen ? (
              <img
                ref={image}
                className="browser-viewer-frame"
                src={`data:${frame.mime};base64,${frame.data_base64}`}
                // Laid out as the remote screen, whatever the picture's own size: as large as the
                // room allows, at the screen's shape, and never larger than the screen is.
                style={{ aspectRatio: `${screen.width} / ${screen.height}`, width: `min(100cqw, 100cqh * ${screen.width} / ${screen.height}, ${screen.width}px)` }}
                alt=""
                draggable={false}
                onPointerDown={press}
                onPointerUp={release}
                onPointerMove={move}
                onPointerCancel={releaseAll}
              />
            ) : (
              <p className="browser-viewer-waiting">
                {showing === "starting"
                  ? `Starting the viewer on ${hostLabel}…`
                  : showing === "waiting"
                    ? `Connected to ${hostLabel}. Waiting for the first frame…`
                    : `No viewer is running on ${hostLabel}.`}
              </p>
            )}
          </div>
        </div>

        <footer className="browser-viewer-foot">
          {running ? (
            <p id={hintId}>
              Click the page, then type: keys and pasted text go to the browser on {hostLabel}. <kbd>Esc</kbd> stops the viewer.
            </p>
          ) : null}
          <p>Frames reach this window only, over ConsensFlow's own authenticated connection to {hostLabel}. They are never sent to agents.</p>
        </footer>
      </div>
    </Dialog>
  );
}
