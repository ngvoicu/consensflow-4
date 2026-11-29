// Where the row of terminals may rest, and where a move along it ends. Measures only: the
// row itself is moved by `dockStrip.ts`.

/** Less than this sideways, a swipe was a slip of the hand: the row goes back where it was. */
export const NUDGE_PX = 24;

/**
 * Where the row may rest: each card's start at the row's padding, and the row's end for the
 * last ones, in order. `lefts` are the cards' left edges in the row's own measure, which
 * scrolls; `end` is the furthest the row scrolls.
 */
export function restsOf(lefts: number[], padding: number, end: number): number[] {
  const places = lefts.map((left) => Math.round(Math.min(end, Math.max(0, left - padding))));
  return [...new Set([0, ...places, end])].sort((a, b) => a - b);
}

/**
 * The resting place nearest the row's place `now` from which a card is whole in view; where
 * none shows it whole (a card wider than the row), its own start.
 */
export function restFor(card: { left: number; right: number }, rests: number[], now: number, room: number, padding: number, end: number): number {
  const fits = rests.filter((rest) => card.left >= rest - 1 && card.right <= rest + room + 1);
  if (fits.length === 0) {
    return Math.min(end, Math.max(0, card.left - padding));
  }
  return fits.reduce((best, rest) => (Math.abs(rest - now) < Math.abs(best - now) ? rest : best));
}

/**
 * Where a swipe that has ended leaves the row: at the next resting place on its way, or,
 * for a nudge, back at the one nearest where it began.
 */
export function settleTo(swipe: { from: number; went: number }, now: number, rests: number[]): number {
  const first = rests[0] ?? 0;
  const last = rests.at(-1) ?? 0;
  if (Math.abs(swipe.went) < NUDGE_PX) {
    return rests.reduce((best, rest) => (Math.abs(rest - swipe.from) < Math.abs(best - swipe.from) ? rest : best), first);
  }
  if (swipe.went > 0) {
    return rests.find((rest) => rest >= now - 1) ?? last;
  }
  return rests.findLast((rest) => rest <= now + 1) ?? first;
}

/** The share of a card's width in view, from its left and to its right, each 0 to 1. */
export function seen(box: { left: number; width: number }, view: { left: number; right: number }): [number, number] {
  if (box.width === 0) {
    return [0, 0];
  }
  const part = (x: number) => Math.min(1, Math.max(0, (x - box.left) / box.width));
  return [part(view.left), part(view.right)];
}

export type View = "none" | "part" | "whole";

export function viewOf(from: number, to: number): View {
  if (to - from < 0.005) {
    return "none";
  }
  return from <= 0.005 && to >= 0.995 ? "whole" : "part";
}

/** The window after `here`, or the one before it; past either end, round. */
export function nextOf(here: number, count: number, back: boolean): number {
  return (here + (back ? count - 1 : 1)) % count;
}

/** The card most in view, by how much of each is seen; the first when none is. */
export function mostSeen(seenOf: Array<[number, number]>): number {
  let best = 0;
  let most = -1;
  seenOf.forEach(([from, to], at) => {
    if (to - from > most) {
      best = at;
      most = to - from;
    }
  });
  return best;
}
