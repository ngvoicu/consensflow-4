// Review of T-16. What the window's terminal believes of bracketed paste, after a history
// whose beginning the host's 2 MiB ring has dropped, and after a reset.
import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Terminal } from "@xterm/headless";
import { describe, expect, it } from "vitest";

const folder = fileURLToPath(new URL("./replays/", import.meta.url));
const replays = readdirSync(folder)
  .filter((name) => name.endsWith(".bin"))
  .sort()
  .map((name) => ({ harness: name.replace(/\.bin$/, ""), bytes: new Uint8Array(readFileSync(folder + name)) }));

function written(terminal: Terminal, data: Uint8Array | string): Promise<void> {
  return new Promise((done) => terminal.write(data, done));
}

/** Where a harness last switched bracketed paste on, and the byte after it. */
function after2004h(bytes: Uint8Array): number {
  const text = Buffer.from(bytes).toString("latin1");
  const at = text.lastIndexOf("\x1b[?2004h");
  return at < 0 ? -1 : at + "\x1b[?2004h".length;
}

describe("bracketed paste as the window's terminal knows it", () => {
  for (const replay of replays) {
    it(`${replay.harness}: on with the whole history, off once its beginning is gone`, async () => {
      const whole = new Terminal({ cols: 120, rows: 40, allowProposedApi: true });
      await written(whole, replay.bytes);
      expect(whole.modes.bracketedPasteMode).toBe(true);

      // What a window attaching later is given when the pane has written more than the ring
      // holds: the same output, without what came first.
      const cut = after2004h(replay.bytes);
      expect(cut).toBeGreaterThan(0);
      const later = new Terminal({ cols: 120, rows: 40, allowProposedApi: true });
      await written(later, replay.bytes.subarray(cut));
      expect(later.modes.bracketedPasteMode).toBe(false);
    });
  }

  it("is off after the reset a resync that lost output does", async () => {
    const terminal = new Terminal({ cols: 120, rows: 40, allowProposedApi: true });
    await written(terminal, replays.find((r) => r.harness === "codex")!.bytes);
    expect(terminal.modes.bracketedPasteMode).toBe(true);
    terminal.reset();
    expect(terminal.modes.bracketedPasteMode).toBe(false);
  });
});
