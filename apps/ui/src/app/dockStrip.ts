// The person's way along the dock's row of terminals. The row moves only when they move it,
// and then a whole card at a time:
//
// - Sideways (a trackpad's swipe, a tilted wheel, Shift and the wheel) is the row's over any
//   card, never its program's: a terminal took a swipe for its scrollback, or a program that
//   took the mouse or the alternate screen for its own keys. Up and down stay the terminal's.
//   The row follows the hand and, once still, comes to rest at the next card on the way.
// - Ctrl+Tab and Ctrl+Shift+Tab go to the next and the previous window, with the keyboard.
// - The map in the dock's head names every window in the row's order, marks the part of the
//   row in view and the window with the keyboard, and goes to the one chosen.
// - A click into a window the dock's edge cuts off brings it whole into view: the person
//   went to it. A drag that selects moves nothing.
// - Typing moves nothing. The browser keeps the caret of the field a terminal types through
//   in view: the field sits at the terminal's cursor, so a key put into it while the cursor
//   was out of view scrolled the row there, and the window beside went out of view.
//
// A card rests with its start at the row's padding, or the row at its end. Where the row
// may rest and where a move ends is measured in `dockRests.ts`.

import { mostSeen, nextOf, restFor, restsOf, seen, settleTo, viewOf } from "./dockRests";

/** How long a glide along the row takes, start to rest. */
const GLIDE_MS = 220;
/** A swipe has ended once its wheel has been still this long (a trackpad's coast included). */
const SETTLE_MS = 140;

const still = () => globalThis.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;

/** A card in the row: its element, its window's name, and the short name its chip shows. */
export interface StripCard {
  card: HTMLElement;
  name: string;
  label: string;
}

export class DockStrip {
  private cards: StripCard[] = [];
  private readonly chips = new Map<HTMLElement, HTMLButtonElement>();
  /** The glide under way: its frame, or null. */
  private glide: number | null = null;
  /** The swipe under way: where the row was when it began, how far it went, its timer. */
  private swipe: { from: number; went: number; timer: ReturnType<typeof setTimeout> | undefined } | null = null;
  /** Where the row was when a key or a text came into a terminal, until the frame after. */
  private held: { left: number; keys: number } | null = null;
  /** Where a press began in a terminal, to tell a click from a drag. */
  private press: { x: number; y: number; host: Element } | null = null;
  private drawing = 0;
  private readonly undo: Array<() => void> = [];

  constructor(
    private readonly stage: HTMLElement,
    private readonly map: HTMLElement | null,
    /** Gives a card's window the keyboard. */
    private readonly focus: (card: HTMLElement) => void,
  ) {
    const on = <K extends keyof HTMLElementEventMap>(target: HTMLElement | Document, type: K, heard: (event: HTMLElementEventMap[K]) => void, options: AddEventListenerOptions) => {
      target.addEventListener(type, heard as EventListener, options);
      this.undo.push(() => target.removeEventListener(type, heard as EventListener, options));
    };
    // Before any terminal's own: a capture on the row runs first, and a stop there keeps the
    // event from the terminal under it.
    on(stage, "wheel", (event) => this.wheel(event), { capture: true, passive: false });
    for (const type of ["keydown", "beforeinput", "compositionstart", "compositionupdate", "paste"] as const) {
      on(stage, type, () => this.hold(), { capture: true });
    }
    on(stage, "scroll", () => this.scrolled(), { passive: true });
    on(stage, "pointerdown", (event) => this.pressed(event), { capture: true });
    on(stage, "click", (event) => this.clicked(event), { capture: true });
    on(document, "keydown", (event) => this.key(event), { capture: true });
    const observer = new ResizeObserver(() => this.draw());
    observer.observe(stage);
    this.undo.push(() => observer.disconnect());
  }

  /** Ends it: nothing of it is heard any more. */
  end(): void {
    this.stop();
    for (const one of this.undo) {
      one();
    }
    this.undo.length = 0;
    if (this.drawing !== 0) {
      cancelAnimationFrame(this.drawing);
    }
    for (const chip of this.chips.values()) {
      chip.remove();
    }
    this.chips.clear();
  }

  /** The cards now in the row, in its order. */
  update(cards: StripCard[]): void {
    this.cards = cards;
    const map = this.map;
    if (map === null) {
      return;
    }
    const chips = cards.map(({ card, name, label }) => {
      let chip = this.chips.get(card);
      if (chip === undefined) {
        chip = document.createElement("button");
        chip.type = "button";
        chip.className = "dock-chip";
        const lamp = document.createElement("span");
        lamp.className = "lamp";
        const text = document.createElement("span");
        text.className = "dock-chip-name";
        chip.append(lamp, text);
        chip.addEventListener("click", () => {
          const entry = this.cards.find((each) => each.card === card);
          if (entry !== undefined) {
            this.go(entry.card);
          }
        });
        this.chips.set(card, chip);
      }
      chip.setAttribute("aria-label", `Go to ${name}'s terminal`);
      chip.dataset.name = name;
      if (chip.lastElementChild) {
        chip.lastElementChild.textContent = label;
      }
      return chip;
    });
    for (const [card, chip] of this.chips) {
      if (!cards.some((entry) => entry.card === card)) {
        this.chips.delete(card);
        chip.remove();
      }
    }
    // In place, as the row's cards: a chip taken out and put back would lose the keyboard.
    let next = map.firstElementChild;
    for (const chip of chips) {
      if (chip === next) {
        next = next.nextElementSibling;
      } else {
        map.insertBefore(chip, next);
      }
    }
    map.hidden = chips.length < 2;
    this.draw();
  }

  /** Goes to `card`: whole in view, its window with the keyboard. */
  go(card: HTMLElement): void {
    this.glideTo(this.restOf(card));
    this.focus(card);
  }

  /** The map again: what a card says (its lamp, the window lit) changed with the board. */
  redraw(): void {
    this.draw();
  }

  /** Ctrl+Tab and Ctrl+Shift+Tab: the next window, or the one before; past either end, round. */
  private key(event: KeyboardEvent): void {
    if (event.key !== "Tab" || !event.ctrlKey || event.altKey || event.metaKey) {
      return;
    }
    if (document.querySelector("dialog[open]")) {
      return;
    }
    // The dock folded away, or nothing in it.
    if (this.cards.length === 0 || this.stage.offsetParent === null) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    const next = this.cards[nextOf(this.current(), this.cards.length, event.shiftKey)];
    if (next) {
      this.go(next.card);
    }
  }

  /** The card the keyboard is in; else the one most in view; else the first. */
  private current(): number {
    const holding = document.activeElement?.closest?.(".terminal-card");
    const index = this.cards.findIndex((entry) => entry.card === holding);
    return index >= 0 ? index : mostSeen(this.cards.map((entry) => this.seenOf(entry.card)));
  }

  private wheel(event: WheelEvent): void {
    let across = event.deltaX;
    let down = event.deltaY;
    // Shift and a wheel that turns only one way: sideways, as every system has it (a Mac's
    // own already gives it sideways).
    if (event.shiftKey && across === 0) {
      [across, down] = [down, 0];
    }
    if (Math.abs(across) <= Math.abs(down)) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    const scale = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? this.stage.clientWidth : 1;
    if (this.glide !== null) {
      this.stop();
    }
    this.held = null;
    this.swipe ??= { from: this.stage.scrollLeft, went: 0, timer: undefined };
    const swipe = this.swipe;
    this.stage.dataset.moving = "true";
    this.stage.scrollLeft += across * scale;
    swipe.went += across * scale;
    clearTimeout(swipe.timer);
    swipe.timer = setTimeout(() => this.settle(), SETTLE_MS);
  }

  /** A swipe has ended: to the next resting place on its way, or back for a nudge. */
  private settle(): void {
    const swipe = this.swipe;
    this.swipe = null;
    if (swipe !== null) {
      this.glideTo(settleTo(swipe, this.stage.scrollLeft, this.rests()));
    }
  }

  private rests(): number[] {
    return restsOf(
      this.cards.map(({ card }) => this.left(card)),
      this.padding(),
      this.endOfRow(),
    );
  }

  private restOf(card: HTMLElement): number {
    const left = this.left(card);
    return restFor({ left, right: left + card.getBoundingClientRect().width }, this.rests(), this.stage.scrollLeft, this.stage.clientWidth, this.padding(), this.endOfRow());
  }

  /** A card's left edge in the row's own measure, which scrolls. */
  private left(card: HTMLElement): number {
    return card.getBoundingClientRect().left - this.stage.getBoundingClientRect().left + this.stage.scrollLeft;
  }

  private padding(): number {
    return Number.parseFloat(getComputedStyle(this.stage).paddingLeft) || 0;
  }

  private endOfRow(): number {
    return Math.max(0, this.stage.scrollWidth - this.stage.clientWidth);
  }

  private glideTo(to: number): void {
    this.stop();
    this.held = null;
    const stage = this.stage;
    const from = stage.scrollLeft;
    if (Math.abs(to - from) < 0.5 || still()) {
      stage.scrollLeft = to;
      this.rest();
      return;
    }
    stage.dataset.moving = "true";
    const start = performance.now();
    const step = (time: number) => {
      const done = Math.min(1, (time - start) / GLIDE_MS);
      stage.scrollLeft = from + (to - from) * (1 - (1 - done) ** 3);
      if (done < 1) {
        this.glide = requestAnimationFrame(step);
      } else {
        this.rest();
      }
    };
    this.glide = requestAnimationFrame(step);
  }

  /** The row at rest: the page's snap is on again, which leaves a resting place where it is. */
  private rest(): void {
    this.glide = null;
    delete this.stage.dataset.moving;
    this.draw();
  }

  /** Whatever moves the row now stops: a glide, a swipe the person has not let go of. */
  private stop(): void {
    if (this.glide !== null) {
      cancelAnimationFrame(this.glide);
    }
    this.glide = null;
    if (this.swipe !== null) {
      clearTimeout(this.swipe.timer);
    }
    this.swipe = null;
    delete this.stage.dataset.moving;
  }

  /**
   * A key or a text is coming into a terminal: wherever the browser scrolls the row to keep
   * that terminal's caret in view, the row goes back. Until the frame after, when its scroll
   * is told.
   */
  private hold(): void {
    if (this.glide !== null || this.swipe !== null) {
      return;
    }
    // Keys come faster than frames: the place held is the one before the first of them, not
    // one the browser has scrolled to since and not yet told.
    const held = this.held ?? { left: this.stage.scrollLeft, keys: 0 };
    held.keys += 1;
    const keys = held.keys;
    this.held = held;
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        if (this.held === held && held.keys === keys) {
          this.held = null;
        }
      }),
    );
  }

  private scrolled(): void {
    const held = this.held;
    if (held !== null && this.glide === null && this.swipe === null && Math.abs(this.stage.scrollLeft - held.left) > 0.5) {
      this.stage.scrollLeft = held.left;
    }
    this.draw();
  }

  private pressed(event: PointerEvent): void {
    const host = (event.target as Element | null)?.closest?.(".terminal-host");
    this.press = host ? { x: event.clientX, y: event.clientY, host } : null;
  }

  private clicked(event: MouseEvent): void {
    const press = this.press;
    this.press = null;
    if (press === null || event.detail !== 1 || event.button !== 0) {
      return;
    }
    if ((event.target as Element | null)?.closest?.(".terminal-host") !== press.host) {
      return;
    }
    if (Math.hypot(event.clientX - press.x, event.clientY - press.y) > 4) {
      return;
    }
    const card = press.host.closest<HTMLElement>(".terminal-card");
    if (!card) {
      return;
    }
    const [from, to] = this.seenOf(card);
    if (from <= 0.001 && to >= 0.999) {
      return;
    }
    this.glideTo(this.restOf(card));
  }

  private seenOf(card: HTMLElement): [number, number] {
    const box = card.getBoundingClientRect();
    const left = this.stage.getBoundingClientRect().left + this.stage.clientLeft;
    return seen(box, { left, right: left + this.stage.clientWidth });
  }

  /** The map as the row is now, at most once a frame (batched DOM reads before writes, `ARCH-27`). */
  private draw(): void {
    if (this.map === null || this.drawing !== 0) {
      return;
    }
    this.drawing = requestAnimationFrame(() => {
      this.drawing = 0;
      const holding = document.activeElement?.closest?.(".terminal-card");
      const stageLeft = this.stage.getBoundingClientRect().left + this.stage.clientLeft;
      const stageRight = stageLeft + this.stage.clientWidth;
      // Phase 1: Batch all layout/DOM reads before any mutations to prevent layout thrashing.
      const snapshots: Array<{
        chip: HTMLElement;
        from: number;
        to: number;
        focused: boolean;
        typing: boolean;
        lampState: string;
        chipName: string;
      }> = [];
      for (const { card } of this.cards) {
        const chip = this.chips.get(card);
        if (chip === undefined) {
          continue;
        }
        const [from, to] = seen(card.getBoundingClientRect(), { left: stageLeft, right: stageRight });
        snapshots.push({
          chip,
          from,
          to,
          focused: card.dataset.focused === "true",
          typing: card === holding,
          lampState: card.querySelector<HTMLElement>(".terminal-head .lamp")?.dataset.state ?? "closed",
          chipName: chip.dataset.name ?? "",
        });
      }
      // Phase 2: Apply all DOM writes together.
      for (const { chip, from, to, focused, typing, lampState, chipName } of snapshots) {
        const view = viewOf(from, to);
        chip.dataset.view = view;
        chip.style.setProperty("--seen-from", from.toFixed(3));
        chip.style.setProperty("--seen-to", to.toFixed(3));
        chip.dataset.keys = String(focused);
        chip.dataset.typing = String(typing);
        const lamp = chip.firstElementChild as HTMLElement | null;
        if (lamp) {
          lamp.dataset.state = lampState;
        }
        const where = view === "whole" ? "in view" : view === "part" ? "partly in view" : to <= 0 ? "out of view, to the right" : "out of view, to the left";
        chip.title = `${chipName}: ${where}. Ctrl+Tab and Ctrl+Shift+Tab go from window to window.`;
      }
    });
  }
}
