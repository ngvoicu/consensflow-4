import { describe, expect, it } from "vitest";
import type { MemberView } from "../bindings/MemberView";
import { COUNSEL_CAP, designerHarness, draftOf, hireCountFor, imageHarnesses, isMenuKey, menuItemAfter, nameFromFolder, nextCounselName, placedWithin, specOf, projectToShow } from "./projectForms";

describe("a member in a dialog", () => {
  const member: MemberView = { name: "w1", role: "worker", harness: "codex", model: null, effort: null, modelName: null, args: ["-a", "never"], paneId: null, running: false, status: null, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, note: null, ownHands: false, backupOf: null, terminals: [], tier: "complex" };

  it("is shown with what it runs on: its model as its list names it, its effort, and the arguments it was given before", () => {
    expect(draftOf(member)).toEqual({ name: "w1", harness: "codex", model: "", effort: "", read: null, args: ["-a", "never"], ownHands: false, role: "worker", tier: "complex" });
    // Devin's launch id holds the effort; the picker shows the model as Devin lists it.
    expect(draftOf({ ...member, harness: "devin", model: "swe-2-low", modelName: "swe-2", effort: "low" })).toMatchObject({ model: "swe-2", effort: "low" });
  });

  it("is sent with its model, its effort, and the read the model was picked from", () => {
    const draft = { name: " w2 ", harness: "pi", model: "openai/gpt-5.6-luna", effort: "low", read: "abc.1", args: [], ownHands: true, role: "reviewer" as const, tier: "light" as const };
    expect(specOf(draft, "taking")).toEqual({ name: "w2", role: "reviewer", harness: "pi", model: "openai/gpt-5.6-luna", effort: "low", read: "abc.1", args: [], ownHands: false, tier: "light", backupOf: null });
    // No model picked: the harness's own, and so no effort.
    expect(specOf({ ...draft, model: "" }, "chief")).toMatchObject({ role: "chief", model: null, effort: null, tier: null });
    // The harness's own effort.
    expect(specOf({ ...draft, effort: "" }, "taking")).toMatchObject({ effort: null });
    // Own hands belongs strictly to the Chief; leads and workers never send ownHands: true.
    expect(specOf({ ...draft, tier: "" }, "chief")).toMatchObject({ ownHands: true, tier: null });
    expect(specOf({ ...draft, tier: "" }, "lead")).toMatchObject({ ownHands: false, tier: null });
    expect(specOf({ ...draft, tier: "" }, "counsel")).toMatchObject({ ownHands: false, tier: null });
  });

  it("is sent, as an image designer, on the harness picked with no model, effort, read or tier", () => {
    const draft = { name: "d1", harness: "agy", model: "gemini-3", effort: "high", read: "abc.1", args: [], ownHands: false, role: "designer" as const, tier: "light" as const };
    expect(specOf(draft, "taking")).toEqual({ name: "d1", role: "designer", harness: "agy", model: null, effort: null, read: null, args: [], ownHands: false, tier: null, backupOf: null });
    expect(specOf({ ...draft, harness: "codex" }, "taking")).toMatchObject({ harness: "codex", model: null, effort: null, read: null, tier: null });
    // None picked yet: Codex.
    expect(specOf({ ...draft, harness: "" }, "taking")).toMatchObject({ harness: "codex", model: null, effort: null, read: null, tier: null });
    // None picked yet, on a host whose pick is Antigravity: Antigravity.
    expect(specOf({ ...draft, harness: "" }, "taking", "agy")).toMatchObject({ harness: "agy", model: null, effort: null, read: null, tier: null });
    // The fallback is the designer's only: no other member is moved onto it.
    expect(specOf({ ...draft, role: "worker", harness: "" }, "taking", "agy")).toMatchObject({ harness: "" });
  });
});

describe("the harnesses an image designer may run on", () => {
  const h = (id: string, canGenerateImages: boolean) => ({ id, canGenerateImages });

  it("are those the host says can generate images, in its order", () => {
    expect(imageHarnesses([h("claude", false), h("agy", true), h("pi", false), h("codex", true)]).map((one) => one.id)).toEqual(["agy", "codex"]);
    expect(imageHarnesses(null)).toEqual([]);
  });

  it("start a new designer on Codex when it can draw, else the first that can, else Codex", () => {
    expect(designerHarness([h("agy", true), h("codex", true)])).toBe("codex");
    expect(designerHarness([h("codex", false), h("agy", true)])).toBe("agy");
    expect(designerHarness([h("claude", false)])).toBe("codex");
    expect(designerHarness(undefined)).toBe("codex");
  });

  it("prefer one on this computer: Codex when it is, else the first that is, else as if none were", () => {
    const at = (id: string, canGenerateImages: boolean, installed: boolean) => ({ id, canGenerateImages, installed });
    // Codex on this computer.
    expect(designerHarness([at("agy", true, true), at("codex", true, true)])).toBe("codex");
    expect(designerHarness([at("agy", true, false), at("codex", true, true)])).toBe("codex");
    // Codex not on this computer, Antigravity is: Antigravity, whatever the host's order.
    expect(designerHarness([at("codex", true, false), at("agy", true, true)])).toBe("agy");
    expect(designerHarness([at("agy", true, true), at("codex", true, false)])).toBe("agy");
    // Neither on this computer: Codex, as when the host says nothing of either.
    expect(designerHarness([at("agy", true, false), at("codex", true, false)])).toBe("codex");
    expect(designerHarness([h("agy", true), h("codex", true)])).toBe("codex");
    // Only Antigravity can draw: Antigravity, on this computer or not.
    expect(designerHarness([at("codex", false, true), at("agy", true, true)])).toBe("agy");
    expect(designerHarness([at("codex", false, true), at("agy", true, false)])).toBe("agy");
    // One on this computer that cannot draw does not count.
    expect(designerHarness([at("claude", false, true), at("agy", true, false), at("codex", true, false)])).toBe("codex");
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

describe("a hire into a slot, shared by New project and Project settings", () => {
  it("makes 1× to 5×, never more than the slot has room for, and one in a slot of one", () => {
    expect(hireCountFor("lead", undefined, 0)).toEqual({ count: 1, most: 5 });
    expect(hireCountFor("worker", 4, 0)).toEqual({ count: 4, most: 5 });
    expect(hireCountFor("worker", 4, 3)).toEqual({ count: 2, most: 2 });
    expect(hireCountFor("worker", 9, 5)).toEqual({ count: 1, most: 1 });
    expect(hireCountFor("designer", 3, 0)).toEqual({ count: 1, most: 1 });
  });

  it("offers a new Counsel a name not taken, up to the cap of two", () => {
    expect(COUNSEL_CAP).toBe(2);
    expect(nextCounselName([])).toBe("counsel");
    expect(nextCounselName(["chief", "counsel"])).toBe("counsel2");
    expect(nextCounselName(["counsel", "counsel2"])).toBe("counsel3");
  });
});
