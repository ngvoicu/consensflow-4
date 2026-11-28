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
