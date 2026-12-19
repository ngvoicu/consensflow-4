import { describe, expect, it } from "vitest";
import type { MemberView } from "../bindings/MemberView";
import type { ProjectView } from "../bindings/ProjectView";
import {
  COUNSEL_CAP, designerHarness, draftOf, groupProjects, HIRED_AS_ADVISOR_TIP, hireCountFor, hiredAs, imageHarnesses, isMenuKey, menuItemAfter,
  nameFromFolder, nextCounselName, nextProjectAfterArchive, placedWithin, projectSaid, projectToShow, roleGroupName, roleName, ROUTED_AS_ADVISOR_TIP,
  routedAs, SLOT_ROLES, slotRoleOf, specOf, TAKING_ROLES,
} from "./projectForms";

describe("a member in a dialog", () => {
  const member: MemberView = { name: "w1", role: "worker", harness: "codex", model: null, effort: null, modelName: null, args: ["-a", "never"], paneId: null, running: false, status: null, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" }, terminals: [], tier: "complex" };

  it("is shown with what it runs on: its model as its list names it, its effort, and the arguments it was given before", () => {
    expect(draftOf(member)).toEqual({ name: "w1", harness: "codex", model: "", effort: "", read: null, args: ["-a", "never"], role: "worker", tier: "complex" });
    // Devin's launch id holds the effort; the picker shows the model as Devin lists it.
    expect(draftOf({ ...member, harness: "devin", model: "swe-2-low", modelName: "swe-2", effort: "low" })).toMatchObject({ model: "swe-2", effort: "low" });
  });

  it("is sent with its model, its effort, and the read the model was picked from", () => {
    const draft = { name: " w2 ", harness: "pi", model: "openai/gpt-5.6-luna", effort: "low", read: "abc.1", args: [], role: "reviewer" as const, tier: "light" as const };
    expect(specOf(draft, "taking")).toEqual({ name: "w2", role: "reviewer", harness: "pi", model: "openai/gpt-5.6-luna", effort: "low", read: "abc.1", args: [], tier: "light" });
    // No model picked: the harness's own, and so no effort.
    expect(specOf({ ...draft, model: "" }, "chief")).toMatchObject({ role: "chief", model: null, effort: null, tier: null });
    // The harness's own effort.
    expect(specOf({ ...draft, effort: "" }, "taking")).toMatchObject({ effort: null });
    // Only a member that takes tasks has a tier, whatever the form held.
    for (const kind of ["chief", "lead", "counsel"] as const) {
      expect(specOf(draft, kind)).toMatchObject({ role: kind, tier: null });
    }
  });

  it("is sent, as an image designer, on the harness picked with no model, effort, read or tier", () => {
    const draft = { name: "d1", harness: "agy", model: "gemini-3", effort: "high", read: "abc.1", args: [], role: "designer" as const, tier: "light" as const };
    expect(specOf(draft, "taking")).toEqual({ name: "d1", role: "designer", harness: "agy", model: null, effort: null, read: null, args: [], tier: null });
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

/** A project as the host lists it: active, `closed` (paused), or `archived` (and so paused). */
const listed = (slug: string, state: "active" | "closed" | "archived" = "active", dir = `/${slug}`): ProjectView => ({
  slug,
  name: slug,
  dir,
  description: null,
  paused: state !== "active",
  ...(state === "archived" ? { archived: true } : {}),
});
const slugs = (projects: readonly ProjectView[]) => projects.map((one) => one.slug);

describe("the project shown", () => {
  it("is the one just started, before the list of projects has heard of it", () => {
    // Started, and not in the list yet: kept. (It went back to the first, and a brief typed
    // next went to the other project's lead.)
    expect(projectToShow([listed("solo")], "solo2", "solo2")).toBeNull();
    expect(projectToShow([listed("solo"), listed("solo2")], "solo2", "solo2")).toBeNull();
    // One that is gone from the list: the first.
    expect(projectToShow([listed("solo")], "gone", null)).toBe("solo");
    expect(projectToShow([listed("solo")], null, null)).toBe("solo");
    expect(projectToShow([], null, null)).toBeNull();
    expect(projectToShow(null, null, null)).toBeNull();
  });

  it("is an active one before a closed one before an archived one, whatever the host lists first", () => {
    const all = [listed("old", "archived"), listed("shut", "closed"), listed("live"), listed("live2")];
    expect(projectToShow(all, null, null)).toBe("live");
    expect(projectToShow(all, "gone", null)).toBe("live");
    // None active: the first closed, never the archived one the host lists first.
    expect(projectToShow([listed("old", "archived"), listed("shut", "closed"), listed("shut2", "closed")], null, null)).toBe("shut");
    // Only archived ones are left: the first of them, so the window is not blank.
    expect(projectToShow([listed("old", "archived"), listed("older", "archived")], null, null)).toBe("old");
  });

  it("stays the one the person chose, archived or not", () => {
    const all = [listed("live"), listed("old", "archived")];
    expect(projectToShow(all, "old", null)).toBeNull();
    expect(projectToShow(all, "live", null)).toBeNull();
  });
});

describe("the list of projects in its groups", () => {
  it("puts each project in one group and keeps the host's order within it", () => {
    const all = [listed("c", "closed"), listed("a"), listed("z", "archived"), listed("b"), listed("d", "closed"), listed("y", "archived")];
    const groups = groupProjects(all);
    expect(slugs(groups.active)).toEqual(["a", "b"]);
    expect(slugs(groups.closed)).toEqual(["c", "d"]);
    expect(slugs(groups.archived)).toEqual(["z", "y"]);
    expect(groupProjects([])).toEqual({ active: [], closed: [], archived: [] });
  });

  it("takes a closed project for closed, never for archived: only the person archives", () => {
    // The host opens every project paused: none of them becomes archived by that.
    const groups = groupProjects([listed("a", "closed"), { ...listed("b", "closed"), archived: false }]);
    expect(slugs(groups.closed)).toEqual(["a", "b"]);
    expect(groups.archived).toEqual([]);
  });

  it("goes, when the project shown is archived, to the first still active, else the first closed", () => {
    const all = [listed("shut", "closed"), listed("mine", "closed"), listed("live"), listed("old", "archived")];
    expect(nextProjectAfterArchive(all, "mine")).toBe("live");
    expect(nextProjectAfterArchive([listed("mine", "closed"), listed("shut", "closed"), listed("old", "archived")], "mine")).toBe("shut");
    // The list has heard of the archiving already: the same.
    expect(nextProjectAfterArchive([listed("mine", "archived"), listed("shut", "closed")], "mine")).toBe("shut");
  });

  it("stays on the archived project when every other one is archived too", () => {
    expect(nextProjectAfterArchive([listed("mine", "closed"), listed("old", "archived")], "mine")).toBe("mine");
    expect(nextProjectAfterArchive([listed("mine", "closed")], "mine")).toBe("mine");
  });

  it("says a project by its name, and its slug too where it shares its folder, archived peers counted", () => {
    const alpha = { ...listed("alpha", "active", "/shared"), name: "Alpha" };
    const beta = { ...listed("beta", "archived", "/shared/"), name: "Beta" };
    const solo = { ...listed("solo"), name: "Solo" };
    const all = [alpha, beta, solo];
    expect(projectSaid(all, alpha)).toBe("Alpha (alpha)");
    expect(projectSaid(all, beta)).toBe("Beta (beta)");
    expect(projectSaid(all, solo)).toBe("Solo");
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

  it("offers a new Counsel a name not taken, up to the cap of three: counsel, counsel2, counsel3", () => {
    expect(COUNSEL_CAP).toBe(3);
    expect(nextCounselName([])).toBe("counsel");
    expect(nextCounselName(["chief", "counsel"])).toBe("counsel2");
    expect(nextCounselName(["counsel", "counsel2"])).toBe("counsel3");
    // The first name free, where one in the middle was fired.
    expect(nextCounselName(["counsel", "counsel3"])).toBe("counsel2");
  });
});

describe("Architect / Advisor, one role under either word", () => {
  const hired = (role: MemberView["role"], storedRole?: MemberView["role"]): Pick<MemberView, "role" | "storedRole"> => (storedRole ? { role, storedRole } : { role });

  it("is offered once, named in full, with no Advisor to pick", () => {
    expect(TAKING_ROLES.map((one) => one.role)).toEqual(["worker", "frontend", "architect", "reviewer", "tester", "designer"]);
    expect(SLOT_ROLES.map((one) => one.role)).toEqual(["lead", "worker", "frontend", "architect", "reviewer", "tester", "designer"]);
    expect(TAKING_ROLES.some((one) => /^advisors?$/i.test(one.name) || /^advisors?$/i.test(one.group))).toBe(false);
  });

  it("is named with both words in the singular and both in the plural, never one of each", () => {
    expect(roleName("architect")).toBe("architect / advisor");
    expect(roleGroupName("architect")).toBe("Architects / Advisors");
    // Every heading is written out: none is its role's name with a letter added.
    expect(SLOT_ROLES.map((one) => roleGroupName(one.role))).toEqual([
      "Leads",
      "Workers",
      "Frontend designers",
      "Architects / Advisors",
      "Reviewers",
      "Testers",
      "Image designers",
    ]);
  });

  it("reads a member the host still calls an Advisor as an Architect / Advisor, in its name, its group, its slot and its form", () => {
    expect(roleName("advisor")).toBe("architect / advisor");
    expect(roleGroupName("advisor")).toBe("Architects / Advisors");
    expect(slotRoleOf("advisor")).toBe("architect");
    expect(slotRoleOf("architect")).toBe("architect");
    // Reviewer and Tester stay themselves; a Chief and a Counsel hold no slot.
    expect([slotRoleOf("reviewer"), slotRoleOf("tester"), slotRoleOf("chief"), slotRoleOf("counsel")]).toEqual(["reviewer", "tester", null, null]);
    const advisor: MemberView = { name: "ad1", role: "advisor", harness: "codex", model: null, effort: null, modelName: null, args: [], paneId: null, running: false, status: null, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" }, terminals: [], tier: "complex" };
    expect(draftOf(advisor)).toMatchObject({ name: "ad1", role: "architect", tier: "complex" });
  });

  it("says what a member was hired as only where that was Advisor, from the live or the stored word", () => {
    expect(hiredAs(hired("advisor"))).toBe("hired as advisor");
    expect(hiredAs(hired("architect", "advisor"))).toBe("hired as advisor");
    expect(hiredAs(hired("architect"))).toBeNull();
    expect(hiredAs(hired("reviewer"))).toBeNull();
    expect(HIRED_AS_ADVISOR_TIP).toContain("works as an Architect / Advisor");
  });

  it("says what a task was routed as only where that was Advisor, from the live or the stored word", () => {
    expect(routedAs({ role: "advisor" })).toBe("routed as advisor");
    expect(routedAs({ role: "architect", storedRole: "advisor" })).toBe("routed as advisor");
    expect(routedAs({ role: "architect" })).toBeNull();
    expect(routedAs({ role: "worker" })).toBeNull();
    expect(routedAs(null)).toBeNull();
    expect(ROUTED_AS_ADVISOR_TIP).toContain("is an Architect / Advisor task");
  });
});
