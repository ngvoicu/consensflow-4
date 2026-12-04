import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { channels, contrast, dimRules, dimStep, extended, themeFrom } from "./look";

// The colours as the window's own stylesheet says them (following relative @import layers).
const loadSheet = (at: URL): string =>
  readFileSync(at, "utf8").replace(/@import\s+"(\.[^"]+)";/g, (_, next: string) => loadSheet(new URL(next, at)));
const SHEET = loadSheet(new URL("../styles.css", import.meta.url));
const said = (name: string) => new RegExp(`${name}:\\s*([^;]+);`).exec(SHEET)?.[1] ?? "";
const THEME = themeFrom(said);
const SHARE = Number.parseFloat(said("--term-dim"));
const FLOOR = Number.parseFloat(said("--term-dim-contrast"));

describe("a terminal's colours", () => {
  it("are the stylesheet's, all of them", () => {
    expect(THEME.background).toBe("#0e0e11");
    expect(THEME.foreground).toBe("#e4e4e7");
    expect(Object.keys(THEME)).toHaveLength(21);
    expect(THEME.cursorAccent).toBe(THEME.background);
  });

  it("leaves to xterm what the stylesheet does not say", () => {
    expect(themeFrom(() => "")).toEqual({});
  });
});

describe("reading a colour", () => {
  it("takes three or six hex digits and nothing else", () => {
    expect(channels("#fff")).toEqual([255, 255, 255]);
    expect(channels("#0e0e11")).toEqual([14, 14, 17]);
    expect(channels("rgba(1, 2, 3, .4)")).toBeNull();
    expect(channels(undefined)).toBeNull();
  });

  it("measures contrast as WCAG does", () => {
    expect(contrast([255, 255, 255], [0, 0, 0])).toBeCloseTo(21, 5);
    expect(contrast([0, 0, 0], [255, 255, 255])).toBeCloseTo(21, 5);
    expect(contrast([14, 14, 17], [14, 14, 17])).toBe(1);
  });

  it("knows the 256 as xterm draws them", () => {
    expect(extended(16)).toEqual([0, 0, 0]);
    expect(extended(21)).toEqual([0, 0, 255]);
    expect(extended(196)).toEqual([255, 0, 0]);
    expect(extended(231)).toEqual([255, 255, 255]);
    expect(extended(232)).toEqual([8, 8, 8]);
    expect(extended(255)).toEqual([238, 238, 238]);
  });
});

describe("a program's dim words", () => {
  const well = channels(THEME.background) ?? [];
  const blend = (colour: number[], step: number) => colour.map((value, at) => value * (step / 255) + (well[at] ?? 0) * (1 - step / 255));

  it("are the window's own words at the stylesheet's share, which reads", () => {
    const words = channels(THEME.foreground) ?? [];
    const step = dimStep(words, well, SHARE, FLOOR);
    expect(step).toBe(Math.ceil(SHARE * 255));
    expect(contrast(blend(words, step), well)).toBeGreaterThanOrEqual(FLOOR);
  });

  it("read at the floor in each of the sixteen but black, and stay dimmer than the colour itself", () => {
    const sixteen = ["red", "green", "yellow", "blue", "magenta", "cyan", "white", "brightBlack", "brightRed", "brightGreen", "brightYellow", "brightBlue", "brightMagenta", "brightCyan", "brightWhite"] as const;
    for (const name of sixteen) {
      const colour = channels(THEME[name]) ?? [];
      const step = dimStep(colour, well, SHARE, FLOOR);
      expect(contrast(blend(colour, step), well), name).toBeGreaterThanOrEqual(FLOOR);
      expect(step, name).toBeLessThan(255);
    }
  });

  it("draw whole a colour that does not read even so", () => {
    expect(dimStep(channels(THEME.black) ?? [], well, SHARE, FLOOR)).toBe(255);
  });

  it("take more than the share where the share would read under the floor", () => {
    // Red at .6 of its opacity reads under 4.5 to 1 on the well.
    const red = channels(THEME.red) ?? [];
    expect(contrast(blend(red, Math.ceil(SHARE * 255)), well)).toBeLessThan(FLOOR);
    expect(dimStep(red, well, SHARE, FLOOR)).toBeGreaterThan(Math.ceil(SHARE * 255));
  });

  it("have a rule for the window's own words, each of the 256, and the colours swapped", () => {
    const rules = dimRules(THEME, SHARE, FLOOR);
    expect(rules).toHaveLength(258);
    expect(rules?.[0]).toMatch(/^\.xterm \.xterm-rows span\.xterm-dim \{ color: rgba\(228, 228, 231, 0\.6000\); \}$/);
    expect(rules?.[1]).toContain(".xterm-dim.xterm-fg-0 ");
    expect(rules?.at(-1)).toContain(".xterm-dim.xterm-fg-257 ");
  });

  it("have none while a colour they stand on is not said", () => {
    expect(dimRules({ ...THEME, blue: "" }, SHARE, FLOOR)).toBeNull();
    expect(dimRules({}, SHARE, FLOOR)).toBeNull();
  });
});
