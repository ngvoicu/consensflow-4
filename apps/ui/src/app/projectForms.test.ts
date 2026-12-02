import { describe, expect, it } from "vitest";
import type { MemberView } from "../bindings/MemberView";
import { argsFromLines, draftOf, isMenuKey, linesFromArgs, menuItemAfter, nameFromFolder, placedWithin, specOf, projectToShow } from "./projectForms";

describe("a harness's arguments in a dialog", () => {
  it("are one on each line, each as it is written", () => {
    // A value with spaces and quotes is one argument: split on spaces it would be three.
    expect(argsFromLines('-a\nnever\n-c\nmodel_reasoning_effort="low and slow"')).toEqual(["-a", "never", "-c", 'model_reasoning_effort="low and slow"']);
  });

  it("leave out empty lines, and a line end of another system", () => {
    expect(argsFromLines("--one\r\n\n   \n--two\n")).toEqual(["--one", "--two"]);
    expect(argsFromLines("")).toEqual([]);
  });

  it("come back as they were written", () => {
    const args = ["-c", 'projects={"/a b"={trust_level="trusted"}}'];
    expect(argsFromLines(linesFromArgs(args))).toEqual(args);
  });
});

describe("a member in a dialog", () => {
  const member: MemberView = { name: "w1", role: "worker", harness: "codex", model: null, effort: null, modelName: null, args: ["-a", "never"], paneId: null, running: false, status: null, unread: 0, held: null, stopped: false, startedOn: null, note: null, ownHands: false, tier: "complex" };

  it("is shown with what it runs on, and no model as an empty field", () => {
    expect(draftOf(member)).toEqual({ name: "w1", harness: "codex", model: "", args: "-a\nnever", ownHands: false, role: "worker", tier: "complex" });
  });

  it("is sent with an empty model as none", () => {
    expect(specOf({ name: " w2 ", harness: "pi", model: "  ", args: "--x\n", ownHands: true, role: "reviewer", tier: "light" }, "taking")).toEqual({ name: "w2", role: "reviewer", harness: "pi", model: null, effort: null, read: null, args: ["--x"], ownHands: false, tier: "light" });
    expect(specOf({ name: "chief", harness: "claude", model: " opus ", args: "", ownHands: false, role: "worker", tier: "complex" }, "chief")).toEqual({ name: "chief", role: "chief", harness: "claude", model: "opus", effort: null, read: null, args: [], ownHands: false, tier: null });
    // Own hands is a Chief's or a lead's: a worker's is never sent as on. A tier is never a lead's.
    expect(specOf({ name: "lead1", harness: "pi", model: "", args: "", ownHands: true, role: "worker", tier: "" }, "lead")).toMatchObject({ ownHands: true, tier: null });
  });
});

describe("the project shown", () => {
  it("is the one just started, before the list of projects has heard of it", () => {
    // Started, and not in the list yet: kept. (It went back to the first, and a brief typed
    // next went to the other project's lead.)
    expect(projectToShow(["solo"], "solo2", "solo2")).toBeNull();
    expect(projectToShow(["solo", "solo2"], "solo2", "solo2")).toBeNull();
    // One that is gone from the list: the first.
    expect(projectToShow(["solo"], "gone", null)).toBe("solo");
    expect(projectToShow(["solo"], null, null)).toBe("solo");
    expect(projectToShow([], null, null)).toBeNull();
  });
});

describe("a project's name from its folder", () => {
  it("is the folder's own name", () => {
    expect(nameFromFolder("/Users/me/work/pantry")).toBe("pantry");
    expect(nameFromFolder("/Users/me/work/pantry/")).toBe("pantry");
    expect(nameFromFolder("C:\\work\\pantry")).toBe("pantry");
    expect(nameFromFolder("")).toBe("");
  });
});

describe("the project's menu", () => {
  it("opens where it was asked for, and whole inside the window", () => {
    expect(placedWithin(100, 168, 1200)).toBe(100);
    expect(placedWithin(1150, 168, 1200)).toBe(1200 - 168 - 8);
    expect(placedWithin(-20, 168, 1200)).toBe(8);
  });

  it("opens from the keyboard on the menu key, or Shift+F10", () => {
    expect(isMenuKey({ key: "ContextMenu", shiftKey: false })).toBe(true);
    expect(isMenuKey({ key: "F10", shiftKey: true })).toBe(true);
    expect(isMenuKey({ key: "F10", shiftKey: false })).toBe(false);
    expect(isMenuKey({ key: "Enter", shiftKey: false })).toBe(false);
  });

  it("goes round its items with the arrow keys, and to its ends with Home and End", () => {
    expect(menuItemAfter("ArrowDown", 0, 3)).toBe(1);
    expect(menuItemAfter("ArrowDown", 2, 3)).toBe(0);
    expect(menuItemAfter("ArrowUp", 0, 3)).toBe(2);
    expect(menuItemAfter("Home", 2, 3)).toBe(0);
    expect(menuItemAfter("End", 0, 3)).toBe(2);
    expect(menuItemAfter("a", 0, 3)).toBeNull();
  });
});
