import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Terminal } from "@xterm/headless";
import { describe, expect, it } from "vitest";
import { sendOnlyThePersonsInput } from "./personsInput";

// What each of the six harnesses wrote to its terminal in one live task, byte for byte
// (`CF4_RECORD_DIR` on the live tests; the owner's address and name written over). This is
// what a pane's history holds, and what the window writes into a terminal every time it
// shows a pane.
const folder = fileURLToPath(new URL("./replays/", import.meta.url));
const replays = readdirSync(folder)
  .filter((name) => name.endsWith(".bin"))
  .sort()
  .map((name) => ({ harness: name.replace(/\.bin$/, ""), bytes: new Uint8Array(readFileSync(folder + name)) }));

function shown(bytes: Uint8Array, quiet: boolean): Promise<string[]> {
  const terminal = new Terminal({ cols: 120, rows: 40, allowProposedApi: true });
  if (quiet) {
    sendOnlyThePersonsInput(terminal);
  }
  const sent: string[] = [];
  terminal.onData((data) => sent.push(data));
  terminal.onBinary((data) => sent.push(data));
  return new Promise((done) => terminal.write(bytes, () => done(sent)));
}

describe("a pane's history written into a terminal", () => {
  it("is there for all six harnesses", () => {
    expect(replays.map((replay) => replay.harness)).toEqual(["agy", "claude", "codex", "devin", "muse", "pi"]);
  });

  it("makes a terminal left as it comes answer old questions", async () => {
    // So that the test below is known to test something: these histories do ask.
    let answers = 0;
    for (const replay of replays) {
      answers += (await shown(replay.bytes, false)).length;
    }
    expect(answers).toBeGreaterThan(0);
  });

  for (const replay of replays) {
    it(`sends nothing back: ${replay.harness}`, async () => {
      expect(await shown(replay.bytes, true)).toEqual([]);
    });
  }
});

// Every harness asks once, near its start, for pastes in brackets. A terminal that has not
// seen that sends a pasted block as it is, and the board would take its line ends for Enter.
// The host's history is a ring that loses its beginning; it puts the modes set in what is
// gone in front of what it gives (cf-panes, `ScrollbackRing`).
describe("a history that has lost its beginning", () => {
  const asksForBrackets = "\x1b[?2004h";
  const written = (terminal: Terminal, data: Uint8Array | string) =>
    new Promise<void>((done) => terminal.write(data, done));

  for (const replay of replays) {
    it(`leaves a terminal bracketing pastes when the modes are in front: ${replay.harness}`, async () => {
      const text = Buffer.from(replay.bytes).toString("latin1");
      const cut = text.lastIndexOf(asksForBrackets) + asksForBrackets.length;
      expect(cut).toBeGreaterThan(asksForBrackets.length - 1);
      const tail = replay.bytes.subarray(cut);

      // As the reviewer showed: without the beginning the terminal does not bracket.
      const bare = new Terminal({ cols: 120, rows: 40, allowProposedApi: true });
      await written(bare, tail);
      expect(bare.modes.bracketedPasteMode).toBe(false);

      // As the host gives it: the modes first. Also after the reset a cut resync does.
      const given = new Terminal({ cols: 120, rows: 40, allowProposedApi: true });
      await written(given, replay.bytes);
      given.reset();
      await written(given, asksForBrackets);
      await written(given, tail);
      expect(given.modes.bracketedPasteMode).toBe(true);
    });
  }
});
