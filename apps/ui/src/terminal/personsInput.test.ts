import { Terminal } from "@xterm/headless";
import { describe, expect, it } from "vitest";
import { sendOnlyThePersonsInput, sentInstead } from "./personsInput";

/** Writes to the terminal as a program in it would, and waits until it is taken in. */
function written(terminal: Terminal, data: string | Uint8Array): Promise<void> {
  return new Promise((done) => terminal.write(data, done));
}

/** A terminal with everything allowed that could make it answer. */
function terminal(): { terminal: Terminal; sent: string[] } {
  const made = new Terminal({
    cols: 100,
    rows: 30,
    allowProposedApi: true,
    windowOptions: {
      getWinSizePixels: true,
      getCellSizePixels: true,
      getWinSizeChars: true,
      getScreenSizeChars: true,
      getWinState: true,
      getWinPosition: true,
      getIconTitle: true,
      getWinTitle: true,
    },
  });
  const sent: string[] = [];
  made.onData((data) => sent.push(data));
  made.onBinary((data) => sent.push(data));
  return { terminal: made, sent };
}

// Every question xterm.js answers by itself, from its own source: device attributes,
// status and cursor position, a mode's state, window size, a setting's state.
const QUESTIONS: Record<string, string> = {
  "what terminal are you": "\x1b[c",
  "what terminal are you, at more length": "\x1b[>c",
  "are you well": "\x1b[5n",
  "where is the cursor": "\x1b[6n",
  "where is the cursor, the other way": "\x1b[?6n",
  "is pasting in brackets on": "\x1b[?2004$p",
  "is insert mode on": "\x1b[4$p",
  "how many rows and columns": "\x1b[18t",
  "which colours are set for text": "\x1bP$qm\x1b\\",
  "the kitty keyboard question": "\x1b[?u",
  "focus reports on, then a question": "\x1b[?1004h\x1b[c",
};

describe("what a terminal sends by itself", () => {
  it("answers questions when left as it comes", async () => {
    // So that the tests below are known to ask something: left alone, it answers.
    const { terminal: left, sent } = terminal();
    for (const question of Object.values(QUESTIONS)) {
      await written(left, question);
    }
    expect(sent.length).toBeGreaterThan(5);
  });

  for (const [what, question] of Object.entries(QUESTIONS)) {
    it(`sends nothing when asked: ${what}`, async () => {
      const { terminal: quiet, sent } = terminal();
      sendOnlyThePersonsInput(quiet);
      await written(quiet, question);
      expect(sent).toEqual([]);
    });
  }

  it("still sends what the person types, each key as one piece", async () => {
    const { terminal: quiet, sent } = terminal();
    sendOnlyThePersonsInput(quiet);
    await written(quiet, "\x1b[c");
    quiet.input("y");
    quiet.input("\x1b[A");
    quiet.input("\x1b[200~two\rlines\r\x1b[201~");
    expect(sent).toEqual(["y", "\x1b[A", "\x1b[200~two\rlines\r\x1b[201~"]);
  });

  it("sends nothing else that is said not to be the person's, but for focus got and lost", () => {
    const { terminal: quiet, sent } = terminal();
    sendOnlyThePersonsInput(quiet);
    quiet.input("\x1b[?1;2c", false);
    quiet.input("\x1b[12;40R", false);
    quiet.input("\x1b]11;rgb:0000/0000/0000\x1b\\", false);
    quiet.input("\x1b[I\x1b[O", false);
    expect(sent).toEqual([]);
    quiet.input("\x1b[I", false);
    quiet.input("\x1b[O", false);
    expect(sent).toEqual(["\x1b[I", "\x1b[O"]);
  });

  it("sends Shift+Enter as a new line in what is being written, and leaves every other key alone", () => {
    const key = (over: Partial<Parameters<typeof sentInstead>[0]>, harness?: string) =>
      sentInstead({ type: "keydown", key: "Enter", shiftKey: false, ctrlKey: false, altKey: false, metaKey: false, ...over }, harness);
    // A line feed, what a terminal sends for Ctrl+J, is a new line in the prompt of these six.
    // `ESC` Enter (Alt+Enter) would send the draft in Pi, so an unknown harness never gets it.
    for (const harness of ["claude", "codex", "pi", "devin", "muse", "agy", undefined]) {
      expect(key({ shiftKey: true }, harness), harness).toBe("\n");
    }
    // Grok Build drops a line feed on Windows, and takes `ESC` Enter for a new line everywhere.
    expect(key({ shiftKey: true }, "grok")).toBe("\x1b\r");
    for (const harness of ["grok", undefined]) {
      // Plain Enter sends; so do the other combinations, as xterm.js has them.
      expect(key({}, harness)).toBeNull();
      expect(key({ shiftKey: true, ctrlKey: true }, harness)).toBeNull();
      expect(key({ shiftKey: true, key: "a" }, harness)).toBeNull();
      // Once for a key, on its way down.
      expect(key({ shiftKey: true, type: "keyup" }, harness)).toBeNull();
      expect(key({ shiftKey: true, type: "keypress" }, harness)).toBeNull();
    }
  });

  it("refuses a terminal it cannot make sure of", () => {
    expect(() => sendOnlyThePersonsInput({})).toThrow();
    expect(() => sendOnlyThePersonsInput({ _core: {} })).toThrow();
  });
});
