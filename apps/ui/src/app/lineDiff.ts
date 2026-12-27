// Two short texts side by side, line by line: which lines went, and which came.

export interface DiffLine {
  text: string;
  /** Not in the other text at this place. */
  changed: boolean;
}

/** The lines of `before` and `after`, marked where they are not part of the longest run of lines both hold in order. */
export function lineDiff(before: string, after: string): { before: DiffLine[]; after: DiffLine[] } {
  const old = before === "" ? [] : before.split("\n");
  const now = after === "" ? [] : after.split("\n");
  // common[i][j]: how many lines `old` from i and `now` from j share, in order.
  const common = Array.from({ length: old.length + 1 }, () => new Array<number>(now.length + 1).fill(0));
  const at = (i: number, j: number) => common[i]?.[j] ?? 0;
  for (let i = old.length - 1; i >= 0; i -= 1) {
    for (let j = now.length - 1; j >= 0; j -= 1) {
      common[i]![j] = old[i] === now[j] ? at(i + 1, j + 1) + 1 : Math.max(at(i + 1, j), at(i, j + 1));
    }
  }
  const out = {
    before: old.map((text): DiffLine => ({ text, changed: true })),
    after: now.map((text): DiffLine => ({ text, changed: true })),
  };
  for (let i = 0, j = 0; i < old.length && j < now.length; ) {
    if (old[i] === now[j]) {
      out.before[i]!.changed = false;
      out.after[j]!.changed = false;
      i += 1;
      j += 1;
    } else if (at(i + 1, j) >= at(i, j + 1)) {
      i += 1;
    } else {
      j += 1;
    }
  }
  return out;
}
