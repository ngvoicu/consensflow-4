import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { Terminal } from "@xterm/headless";
import { describe, expect, it } from "vitest";
import { sendOnlyThePersonsInput } from "./personsInput";

// What each of the seven harnesses wrote to its terminal in one live task, byte for byte
// (`CF4_RECORD_DIR` on the live tests; the owner's address and name written over). This is
// what a pane's history holds, and what the window writes into a terminal every time it
// shows a pane. Grok Build's is of a real Grok 2.0.25 on a stand-in model, up to its exit:
// tool calls, a sub-agent, `/compact`, then `/new`.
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
  it("is there for all seven harnesses", () => {
    expect(replays.map((replay) => replay.harness)).toEqual(["agy", "claude", "codex", "devin", "grok", "muse", "pi"]);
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

// Grok Build reports its terminal's status in plain records (OSC 7501), and beside them that of
// each session (`s0`, then `s1` after `/new`) and each sub-agent (`s0/<id>`), named by an id. The
// host takes a member's status from the plain ones alone (cf-panes, `ProgramStatusTable`).
describe("the statuses in Grok Build's history", () => {
  interface Told {
    id: string | undefined;
    state: string;
  }

  async function statusesIn(bytes: Uint8Array): Promise<Told[]> {
    const terminal = new Terminal({ cols: 120, rows: 40, allowProposedApi: true });
    const told: Told[] = [];
    terminal.parser.registerOscHandler(7501, (record) => {
      const fields = new Map(record.split(":").map((field) => field.split("=", 2) as [string, string]));
      const state = fields.get("state");
      if (state !== undefined) {
        told.push({ id: fields.get("id"), state });
      }
      return true;
    });
    await new Promise<void>((done) => terminal.write(bytes, done));
    return told;
  }

  it("tell the terminal's own in plain records, whatever its sessions and sub-agents report between them", async () => {
    const told = await statusesIn(replays.find((replay) => replay.harness === "grok")!.bytes);

    const main: string[] = [];
    const beside: Array<{ id: string; state: string; main: string | undefined }> = [];
    for (const { id, state } of told) {
      if (id === undefined) {
        main.push(state);
      } else {
        beside.push({ id, state, main: main.at(-1) });
      }
    }

    expect(main).toEqual([
      "idle",
      ...["working", "working", "done"], // a tool call
      ...["working", "working", "working", "done"], // a sub-agent
      ...["working", "done"], // a command left running
      ...["working", "done"], // that command's end
      ...["working", "idle"], // `/compact`
      ...["working", "done"],
      ...["working", "done"], // after `/new`
    ]);
    const subAgent = "s0/336fc7f131524f9a868303f9b217a2b2";
    expect(beside).toEqual([
      { id: subAgent, state: "working", main: "working" },
      { id: subAgent, state: "working", main: "working" },
      { id: subAgent, state: "working", main: "working" },
      // Taken for the terminal's own, this would end the turn while Grok still works.
      { id: subAgent, state: "done", main: "working" },
      { id: subAgent, state: "clear", main: "done" },
      { id: "s0", state: "done", main: "done" },
      { id: "s1", state: "idle", main: "done" },
      { id: "s1", state: "working", main: "working" },
      { id: "s1", state: "done", main: "done" },
    ]);
  });
});
