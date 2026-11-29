// How a terminal is drawn: the page's colours for it, and a program's dim words made
// readable. The colours are the stylesheet's (`--term-*` on `:root`); what it does not say
// stays xterm's own.

/** xterm's names for its colours, and the stylesheet's. The sixteen follow the first five. */
const NAMES = {
  background: "background",
  foreground: "foreground",
  cursor: "cursor",
  cursorAccent: "background",
  selectionBackground: "selection",
  black: "black",
  red: "red",
  green: "green",
  yellow: "yellow",
  blue: "blue",
  magenta: "magenta",
  cyan: "cyan",
  white: "white",
  brightBlack: "bright-black",
  brightRed: "bright-red",
  brightGreen: "bright-green",
  brightYellow: "bright-yellow",
  brightBlue: "bright-blue",
  brightMagenta: "bright-magenta",
  brightCyan: "bright-cyan",
  brightWhite: "bright-white",
} as const;

export type TermTheme = Partial<Record<keyof typeof NAMES, string>>;

const SIXTEEN = Object.keys(NAMES).slice(5) as Array<keyof typeof NAMES>;

/** The terminals' colours as `read` gives the stylesheet's `--term-<name>`. */
export function themeFrom(read: (name: string) => string): TermTheme {
  const said: TermTheme = {};
  for (const [key, name] of Object.entries(NAMES) as Array<[keyof typeof NAMES, string]>) {
    const value = read(`--term-${name}`).trim();
    if (value) {
      said[key] = value;
    }
  }
  return said;
}

type Colour = [number, number, number];

/** `#rgb` or `#rrggbb` as its three channels, or null. */
export function channels(colour: string | undefined): Colour | null {
  const hex = /^#([\da-f]{3}|[\da-f]{6})$/i.exec(colour ?? "")?.[1];
  if (!hex) {
    return null;
  }
  const full = hex.length === 3 ? [...hex].map((digit) => digit + digit).join("") : hex;
  return [0, 2, 4].map((at) => Number.parseInt(full.slice(at, at + 2), 16)) as Colour;
}

/** WCAG's contrast of two colours, 1 to 21. */
export function contrast(a: number[], b: number[]): number {
  const light = (colour: number[]) => {
    const [r = 0, g = 0, bl = 0] = colour.map((value) => {
      const share = value / 255;
      return share <= 0.03928 ? share / 12.92 : ((share + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * bl;
  };
  const [high = 0, low = 0] = [light(a), light(b)].sort((x, y) => y - x);
  return (high + 0.05) / (low + 0.05);
}

/** Colour 16 to 255 of the 256 as xterm draws them: a 6×6×6 cube, then 24 greys. */
export function extended(index: number): Colour {
  if (index >= 232) {
    const grey = 8 + (index - 232) * 10;
    return [grey, grey, grey];
  }
  const level = (step: number) => (step ? 55 + step * 40 : 0);
  const cube = index - 16;
  return [level(Math.floor(cube / 36)), level(Math.floor(cube / 6) % 6), level(cube % 6)];
}

/**
 * How see-through a dim word in `colour` is drawn on `ground`, in 255ths as a browser keeps
 * it: `share` of its opacity, or the least above that which reads at `floor` to 1, both as
 * the blend is and in the whole steps of each channel the screen draws. A colour that does
 * not read at the floor even whole is drawn whole.
 */
export function dimStep(colour: number[], ground: number[], share: number, floor: number): number {
  const over = (alpha: number) => colour.map((value, at) => value * alpha + (ground[at] ?? 0) * (1 - alpha));
  const reads = (alpha: number) => {
    const blend = over(alpha);
    return Math.min(contrast(blend, ground), contrast(blend.map(Math.round), ground)) >= floor;
  };
  let step = Math.ceil(share * 255);
  while (step < 255 && !reads(step / 255)) {
    step += 1;
  }
  return step;
}

/**
 * The rules that draw a program's dim words (ESC[2m: a harness's hints, footers and status
 * lines). xterm draws a dim word at half its colour's opacity, which reads under 4.5 to 1
 * for most colours on the well. Here a dim word is still see-through and still dimmer than
 * its own colour, and reads. One rule for the window's own words, one for each of the 256,
 * and one for the window's colours swapped. None when the theme does not say all of the
 * colours the rules stand on: a rule for the window's own words would outweigh xterm's for a
 * colour that was not said.
 */
export function dimRules(theme: TermTheme, share: number, floor: number): string[] | null {
  const well = channels(theme.background);
  const words = channels(theme.foreground);
  const sixteen = SIXTEEN.map((key) => channels(theme[key]));
  if (!well || !words || sixteen.some((colour) => !colour)) {
    return null;
  }
  const rule = (classes: string, colour: number[], ground: number[] = well) =>
    `.xterm .xterm-rows span.xterm-dim${classes} { color: rgba(${colour.join(", ")}, ${(dimStep(colour, ground, share, floor) / 255).toFixed(4)}); }`;
  const rules = [rule("", words)];
  for (let index = 0; index < 256; index += 1) {
    rules.push(rule(`.xterm-fg-${index}`, index < 16 ? (sixteen[index] as Colour) : extended(index)));
  }
  rules.push(rule(".xterm-fg-257", well, words));
  return rules;
}

/** The terminals' colours as the page's stylesheet says them. */
export function pageTheme(page: Document): TermTheme {
  const style = getComputedStyle(page.documentElement);
  return themeFrom((name) => style.getPropertyValue(name));
}

/** Draws dim words by the rules above, once for the page. */
export function drawDimWords(page: Document, theme: TermTheme): void {
  if (page.getElementById("term-dim")) {
    return;
  }
  const style = getComputedStyle(page.documentElement);
  const share = Number.parseFloat(style.getPropertyValue("--term-dim")) || 0.5;
  const floor = Number.parseFloat(style.getPropertyValue("--term-dim-contrast")) || 1;
  const rules = dimRules(theme, share, floor);
  if (!rules) {
    return;
  }
  const sheet = page.createElement("style");
  sheet.id = "term-dim";
  sheet.textContent = rules.join("\n");
  page.head.append(sheet);
}

/** The system's own monospace: a program's drawing needs its cell widths and box glyphs. */
export const TERMINAL_FONT = 'ui-monospace, "SFMono-Regular", Menlo, Monaco, Consolas, monospace';
