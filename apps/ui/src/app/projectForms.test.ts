import { describe, expect, it } from "vitest";
import type { MemberView } from "../bindings/MemberView";
import type { ProjectView } from "../bindings/ProjectView";
import {
  continuesOutsideSessions, COUNSEL_CAP, draftOf, groupOfParent, hasSiblingThreads, HIRED_AS_ADVISOR_TIP, hireCountFor, hiredAs, isMenuKey, menuItemAfter,
  nameFromFolder, nextCounselName, nextProjectAfterArchive, originThreadLabel, parentPeersInFolder, parentsNamed, parentsOf, placedWithin, projectGroup, projectSaid, projectTitle, projectToShow, roleGroupName, roleName, ROUTED_AS_ADVISOR_TIP,
  routedAs, selectParentThreads, SESSION_ID_HINT, sessionIdPlaceholder, sessionIdProblem, sessionSpecsOf, SLOT_ROLES, slotRoleOf, specOf, storesLeaving, TAKING_ROLES, threadName, TIERS,
  trimmedSessionId,
} from "./projectForms";

describe("a member in a dialog", () => {
  const member: MemberView = { name: "w1", role: "worker", harness: "codex", model: null, effort: null, modelName: null, args: ["-a", "never"], paneId: null, running: false, status: null, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" }, terminals: [], tier: "complex" };

  it("is shown with what it runs on: its model as its list names it, its effort, and the arguments it was given before", () => {
    expect(draftOf(member)).toEqual({ name: "w1", harness: "codex", model: "", effort: "", read: null, args: ["-a", "never"], role: "worker", tier: "complex" });
    // Devin's launch id holds the effort; the picker shows the model as Devin lists it.
    expect(draftOf({ ...member, harness: "devin", model: "swe-2-low", modelName: "swe-2", effort: "low" })).toMatchObject({ model: "swe-2", effort: "low" });
  });

  it("is shown with the pick of a Switch that waits on its own harness, and of no other", () => {
    const grok: MemberView = { ...member, name: "chief", role: "chief", harness: "grok", model: "m-1", modelName: "m-1", effort: "low" };
    const waiting = { to: "grok (m-2 · high)", harness: "grok", model: "m-2", effort: "high", skipHistory: false };
    expect(draftOf(grok)).toMatchObject({ model: "m-1", effort: "low" });
    expect(draftOf({ ...grok, pendingSwitch: waiting })).toMatchObject({ harness: "grok", model: "m-2", effort: "high", read: null, args: ["-a", "never"] });
    // To the harness's own model, or a model at its own effort.
    expect(draftOf({ ...grok, pendingSwitch: { to: "grok", harness: "grok", skipHistory: false } })).toMatchObject({ model: "", effort: "" });
    expect(draftOf({ ...grok, pendingSwitch: { to: "grok (m-2)", harness: "grok", model: "m-2", skipHistory: false } })).toMatchObject({ model: "m-2", effort: "" });
    // To another harness: the form keeps the member's own, and so its pick. An older host does not say which.
    expect(draftOf({ ...grok, pendingSwitch: { ...waiting, to: "pi (m-2 · high)", harness: "pi" } })).toMatchObject({ harness: "grok", model: "m-1", effort: "low" });
    expect(draftOf({ ...grok, pendingSwitch: { to: "grok (m-2 · high)", skipHistory: false } })).toMatchObject({ model: "m-1", effort: "low" });
  });

  it("is sent with its model, its effort, and the read the model was picked from", () => {
    const draft = { name: " w2 ", harness: "pi", model: "openai/gpt-5.6-luna", effort: "low", read: "abc.1", args: [], role: "reviewer" as const, tier: "light" as const };
    expect(specOf(draft, "taking")).toEqual({ name: "w2", role: "reviewer", harness: "pi", model: "openai/gpt-5.6-luna", effort: "low", read: "abc.1", args: [], tier: "light" });
    // No model picked: the harness's own, and so no effort.
    expect(specOf({ ...draft, model: "" }, "chief")).toMatchObject({ role: "chief", model: null, effort: null, tier: null });
    // The harness's own effort.
    expect(specOf({ ...draft, effort: "" }, "taking")).toMatchObject({ effort: null });
    // Only a member that takes tasks has a tier, whatever the form held.
    for (const kind of ["chief", "counsel"] as const) {
      expect(specOf(draft, kind)).toMatchObject({ role: kind, tier: null });
    }
  });

  it("treats image designer identically to every other taking role across all harnesses, models, efforts, reads, args, and tiers", () => {
    for (const tier of TIERS) {
      const draft = {
        name: " d1 ",
        harness: "claude",
        model: "claude-opus-5-5",
        effort: "high",
        read: "abc.1",
        args: ["--flag"],
        role: "designer" as const,
        tier,
      };
      expect(specOf(draft, "taking")).toEqual({
        name: "d1",
        role: "designer",
        harness: "claude",
        model: "claude-opus-5-5",
        effort: "high",
        read: "abc.1",
        args: ["--flag"],
        tier,
      });
    }
    expect(specOf({ name: "d1", harness: "pi", model: "", effort: "high", read: "r.1", args: [], role: "designer", tier: "standard" }, "taking")).toEqual({
      name: "d1",
      role: "designer",
      harness: "pi",
      model: null,
      effort: null,
      read: "r.1",
      args: [],
      tier: "standard",
    });
  });
});

/** A project as the host lists it: active, `paused`, `closed` (and so paused), or `archived` (and so closed). */
const listed = (slug: string, state: "active" | "paused" | "closed" | "archived" = "active", dir = `/${slug}`): ProjectView => ({
  slug,
  name: slug,
  dir,
  description: null,
  paused: state !== "active",
  ...(state === "closed" || state === "archived" ? { closed: true } : {}),
  ...(state === "archived" ? { archived: true } : {}),
});
const slugs = (projects: readonly ProjectView[]) => projects.map((one) => one.slug);

describe("the project shown", () => {
  it("is the one just started, before the list of projects has heard of it", () => {
    // Started, and not in the list yet: kept. (It went back to the first, and a brief typed
    // next went to the other project's Chief.)
    expect(projectToShow([listed("solo")], "solo2", "solo2")).toBeNull();
    expect(projectToShow([listed("solo"), listed("solo2")], "solo2", "solo2")).toBeNull();
    // One that is gone from the list: the first.
    expect(projectToShow([listed("solo")], "gone", null)).toBe("solo");
    expect(projectToShow([listed("solo")], null, null)).toBe("solo");
    expect(projectToShow([], null, null)).toBeNull();
    expect(projectToShow(null, null, null)).toBeNull();
  });

  it("is an active one before a paused, a closed and an archived one, whatever the host lists first", () => {
    const all = [listed("old", "archived"), listed("shut", "closed"), listed("live"), listed("live2")];
    expect(projectToShow(all, null, null)).toBe("live");
    expect(projectToShow(all, "gone", null)).toBe("live");
    // None active: the first paused, then the first closed, never the archived one the host lists first.
    expect(projectToShow([listed("old", "archived"), listed("shut", "closed"), listed("shut2", "closed")], null, null)).toBe("shut");
    expect(projectToShow([listed("shut", "closed"), listed("rests", "paused")], null, null)).toBe("rests");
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
  it("puts each project in one group", () => {
    expect((["active", "paused", "closed", "archived"] as const).map((state) => projectGroup(listed("p", state)))).toEqual(["active", "paused", "closed", "archived"]);
  });

  it("takes a project the host opened paused for neither closed nor archived: only the person does either", () => {
    expect(projectGroup({ ...listed("b", "paused"), closed: false, archived: false })).toBe("paused");
  });

  it("goes, when the project shown is archived, to the first still active, else the first paused, else the first closed", () => {
    const all = [listed("shut", "closed"), listed("mine", "closed"), listed("live"), listed("old", "archived")];
    expect(nextProjectAfterArchive(all, "mine")).toBe("live");
    expect(nextProjectAfterArchive([listed("mine", "closed"), listed("shut", "closed"), listed("old", "archived")], "mine")).toBe("shut");
    expect(nextProjectAfterArchive([listed("mine", "closed"), listed("shut", "closed"), listed("rests", "paused")], "mine")).toBe("rests");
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
  it("makes 1× to 5×, never more than the slot has room for, uniformly across all seven taking roles", () => {
    for (const { role } of TAKING_ROLES) {
      expect(hireCountFor(role, undefined, 0)).toEqual({ count: 1, most: 5 });
      expect(hireCountFor(role, 4, 0)).toEqual({ count: 4, most: 5 });
      expect(hireCountFor(role, 4, 3)).toEqual({ count: 2, most: 2 });
      expect(hireCountFor(role, 9, 5)).toEqual({ count: 1, most: 1 });
    }
    expect(hireCountFor("chief", 3, 0)).toEqual({ count: 1, most: 1 });
  });

  it("offers a new Counsel a name not taken, up to the cap of twelve: counsel, counsel2 … counsel12", () => {
    expect(COUNSEL_CAP).toBe(12);
    expect(nextCounselName([])).toBe("counsel");
    const taken = ["chief", "counsel"];
    for (let n = 2; n <= COUNSEL_CAP; n += 1) {
      const next = nextCounselName(taken);
      expect(next).toBe(`counsel${n}`);
      taken.push(next);
    }
    // The first name free, where one in the middle was fired.
    expect(nextCounselName(["counsel", "counsel3"])).toBe("counsel2");
    expect(nextCounselName(["counsel", "counsel2", "counsel3", "counsel4", "counsel5", "counsel6", "counsel7", "counsel9", "counsel10", "counsel11", "counsel12"])).toBe("counsel8");
  });
});

describe("Architect / Advisor, one role under either word", () => {
  const hired = (role: MemberView["role"], storedRole?: MemberView["role"]): Pick<MemberView, "role" | "storedRole"> => (storedRole ? { role, storedRole } : { role });

  it("is offered once, named in full, with no Advisor or Lead to pick", () => {
    expect(TAKING_ROLES.map((one) => one.role)).toEqual(["worker", "frontend", "architect", "reviewer", "tester", "designer", "video"]);
    expect(SLOT_ROLES).toEqual(TAKING_ROLES);
    expect(TAKING_ROLES.some((one) => /^advisors?$/i.test(one.name) || /^advisors?$/i.test(one.group))).toBe(false);
  });

  it("is named with both words in the singular and both in the plural, never one of each", () => {
    expect(roleName("architect")).toBe("architect / advisor");
    expect(roleGroupName("architect")).toBe("Architects / Advisors");
    // Every heading is written out: none is its role's name with a letter added.
    expect(SLOT_ROLES.map((one) => roleGroupName(one.role))).toEqual([
      "Workers",
      "Frontend designers",
      "Architects / Advisors",
      "Reviewers",
      "Testers",
      "Image designers",
      "Video designers",
    ]);
  });

  it("reads a member the host still calls an Advisor as an Architect / Advisor, in its name, its group, its slot and its form", () => {
    expect(roleName("advisor")).toBe("architect / advisor");
    expect(roleGroupName("advisor")).toBe("Architects / Advisors");
    expect(slotRoleOf("advisor")).toBe("architect");
    expect(slotRoleOf("architect")).toBe("architect");
    // Reviewer and Tester stay themselves; a Chief and a Counsel hold no slot.
    expect([slotRoleOf("reviewer"), slotRoleOf("tester"), slotRoleOf("chief"), slotRoleOf("counsel")]).toEqual(["reviewer", "tester", null, null]);
    const advisor: MemberView = { name: "ad1", role: "advisor", harness: "codex", model: null, effort: null, modelName: null, args: [], paneId: null, running: false, status: null, unread: 0, held: null, stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null, availability: { state: "available" }, terminals: [], tier: "complex" };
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

describe("optional Session ID helpers", () => {
  const UUID_V4 = "0d6f4f3e-1111-4222-8333-444455556666";
  const UUID_V7 = "019bca11-1234-7abc-8000-0123456789ab";

  it("trims outer whitespace, omits blanks, and builds clean ProjectStart.sessions entries", () => {
    expect(trimmedSessionId(undefined)).toBeUndefined();
    expect(trimmedSessionId("")).toBeUndefined();
    expect(trimmedSessionId("   \t  ")).toBeUndefined();
    expect(trimmedSessionId(`  ${UUID_V7}  `)).toBe(UUID_V7);

    expect(
      sessionSpecsOf([
        { name: " chief ", sessionId: `  ${UUID_V7}  ` },
        { name: "counsel", sessionId: "   " },
        { name: " counsel2 ", sessionId: "  my.pi_session-1  " },
      ]),
    ).toEqual([
      { member: "chief", sessionId: UUID_V7 },
      { member: "counsel2", sessionId: "my.pi_session-1" },
    ]);
    expect(sessionSpecsOf([{ name: "chief", sessionId: "" }])).toEqual([]);
  });

  it("knows every harness but Grok Build to continue a session begun outside ConsensFlow", () => {
    const harnesses = ["", "claude", "codex", "pi", "devin", "muse", "agy", "grok"];
    expect(harnesses.filter((harness) => !continuesOutsideSessions(harness))).toEqual(["grok"]);
  });

  it("validates UUID harnesses (Claude Code, Codex, Antigravity, Muse) against host syntax rules", () => {
    for (const harness of ["claude", "codex", "agy", "muse"]) {
      expect(sessionIdPlaceholder(harness)).toMatch(/UUID/i);
      expect(sessionIdProblem(harness, "")).toBeNull();
      expect(sessionIdProblem(harness, "   ")).toBeNull();
      for (const good of [UUID_V4, UUID_V7, ` ${UUID_V7.toUpperCase()} `]) {
        expect(sessionIdProblem(harness, good), `${harness} ${good}`).toBeNull();
      }
      for (const bad of [
        UUID_V4.replace(/-/g, ""),
        UUID_V4.replace("1", "g"),
        `${UUID_V4}-extra`,
        "a/b",
        "not-a-uuid",
        `${UUID_V4.slice(0, 10)}\t${UUID_V4.slice(11)}`,
      ]) {
        expect(sessionIdProblem(harness, bad), `${harness} ${bad}`).not.toBeNull();
      }
    }
  });

  it("validates Pi and Devin with distinct host alphabets and rejects paths/files/shell chars", () => {
    expect(sessionIdPlaceholder("pi")).toMatch(/Pi/i);
    expect(sessionIdPlaceholder("devin")).toMatch(/Devin/i);
    expect(sessionIdPlaceholder("")).toMatch(/Choose a harness/i);

    for (const harness of ["pi", "devin"]) {
      for (const good of ["X", "5", "Some_name-1", `  Some_name-1  `, "a".repeat(200)]) {
        expect(sessionIdProblem(harness, good), `${harness} ${good}`).toBeNull();
      }
      expect(sessionIdProblem(harness, "a".repeat(201))).toMatch(/1 to 200/);
      for (const bad of ["a\0b", "a\tb", "a b", "é", "a/b", "a\\b", "-x", "_x", ".x", "a..b", "x.", "a;$b", "a|b"]) {
        expect(sessionIdProblem(harness, bad), `${harness} ${bad}`).not.toBeNull();
      }
    }
    // Pi allows interior dots, rejects trailing hyphen/underscore and .jsonl filenames.
    expect(sessionIdProblem("pi", "a.3_b-9")).toBeNull();
    expect(sessionIdProblem("pi", "session.jsonl")).toMatch(/\.jsonl/i);
    expect(sessionIdProblem("pi", "session.JsOnL")).toMatch(/\.jsonl/i);
    expect(sessionIdProblem("pi", "a-")).not.toBeNull();
    expect(sessionIdProblem("pi", "a_")).not.toBeNull();

    // Devin allows trailing hyphen/underscore, rejects dots.
    expect(sessionIdProblem("devin", "a-")).toBeNull();
    expect(sessionIdProblem("devin", "a_")).toBeNull();
    expect(sessionIdProblem("devin", "a.3_b-9")).not.toBeNull();

    // Unselected harness refuses non-empty ID; hint describes blank, in-place folder, and history boundary.
    expect(sessionIdProblem("", UUID_V7)).toMatch(/harness/i);
    expect(SESSION_ID_HINT).toMatch(/blank.*new session/i);
    expect(SESSION_ID_HINT).toMatch(/project folder/i);
    expect(SESSION_ID_HINT).toMatch(/pre-CF4 history/i);
  });
});

describe("parent projects and threads helpers", () => {
  const thread = (
    slug: string,
    name: string,
    state: "active" | "paused" | "closed" | "archived",
    dir: string,
    workspace?: { id: number; name: string },
  ): ProjectView => ({
    ...listed(slug, state, dir),
    name,
    ...(workspace ? { workspace } : {}),
  });

  const wsPantry = { id: 1, name: "Pantry" };
  const wsLedger = { id: 2, name: "Ledger" };
  const pantryMain = thread("pantry", "Pantry", "active", "/work/pantry", wsPantry);
  const pantryBilling = thread("pantry-billing", "Billing", "closed", "/work/pantry", wsPantry);
  const pantryOld = thread("pantry-old", "Old", "archived", "/work/pantry", wsPantry);
  const ledgerSolo = thread("ledger", "Ledger", "paused", "/work/ledger", wsLedger);
  const kitchenOtherParent = thread("kitchen", "Kitchen", "active", "/work/pantry", { id: 3, name: "Kitchen" });
  const legacyA = thread("legacy-a", "Legacy A", "active", "/work/legacy");
  const legacyB = thread("legacy-b", "Legacy B", "closed", "/work/legacy");

  it("groups by workspace.id in host order and keeps legacy projects without workspace as separate parents", () => {
    const parents = parentsOf([pantryMain, ledgerSolo, pantryBilling, legacyA, legacyB]);
    expect(parents.map((one) => ({ key: one.key, foldId: one.foldId, name: one.name, slugs: one.threads.map((t) => t.slug) }))).toEqual([
      { key: "ws:1", foldId: "1", name: "Pantry", slugs: ["pantry", "pantry-billing"] },
      { key: "ws:2", foldId: "2", name: "Ledger", slugs: ["ledger"] },
      { key: "slug:legacy-a", foldId: null, name: "Legacy A", slugs: ["legacy-a"] },
      { key: "slug:legacy-b", foldId: null, name: "Legacy B", slugs: ["legacy-b"] },
    ]);
  });

  it("picks the liveliest non-archived thread group for a parent (Active > Paused > Closed > Archived)", () => {
    expect(groupOfParent([pantryOld, pantryBilling, pantryMain])).toBe("active");
    expect(groupOfParent([pantryOld, pantryBilling, ledgerSolo])).toBe("paused");
    expect(groupOfParent([pantryOld, pantryBilling])).toBe("closed");
    expect(groupOfParent([pantryOld])).toBe("archived");
  });

  it("labels a thread matching its workspace name as Main, and keeps distinct thread names as-is", () => {
    expect(threadName(pantryMain)).toBe("Main");
    expect(threadName(pantryBilling)).toBe("Billing");
    expect(threadName(legacyA)).toBe("Legacy A");
  });

  it("formats Project / Thread for every workspace and appends slug only when another parent shares the folder", () => {
    const soloFolder = [pantryMain, pantryBilling, ledgerSolo];
    expect(hasSiblingThreads(soloFolder, pantryMain)).toBe(true);
    expect(hasSiblingThreads(soloFolder, ledgerSolo)).toBe(false);
    expect(parentPeersInFolder(soloFolder, pantryMain)).toEqual([]);
    expect(projectTitle(pantryMain)).toBe("Pantry / Main");
    expect(projectTitle(pantryBilling)).toBe("Pantry / Billing");
    expect(projectTitle(ledgerSolo)).toBe("Ledger / Main");
    expect(projectSaid(soloFolder, pantryMain)).toBe("Pantry / Main");
    expect(projectSaid(soloFolder, pantryBilling)).toBe("Pantry / Billing");
    expect(projectSaid(soloFolder, ledgerSolo)).toBe("Ledger / Main");

    // Another parent sharing /work/pantry triggers the slug suffix, while sibling threads alone never do.
    const withOtherParent = [...soloFolder, kitchenOtherParent];
    expect(parentPeersInFolder(withOtherParent, pantryMain).map((one) => one.slug)).toEqual(["kitchen"]);
    expect(projectSaid(withOtherParent, pantryMain)).toBe("Pantry / Main (pantry)");
    expect(projectSaid(withOtherParent, pantryBilling)).toBe("Pantry / Billing (pantry-billing)");
    expect(projectSaid(withOtherParent, kitchenOtherParent)).toBe("Kitchen / Main (kitchen)");

    expect(parentsNamed(parentsOf(withOtherParent))).toBe("Pantry (2 threads), Ledger (ledger) and Kitchen (kitchen)");
  });

  it("calls the thread something came from as the sidebar does, and by its stored name where no one thread has it", () => {
    const reminders = thread("pantry-reminders", "reminders", "active", "/work/pantry", wsPantry);
    const all = [pantryMain, pantryBilling, pantryOld, reminders, ledgerSolo];
    const from = (name: string, projects = all, slug = "pantry-reminders") => originThreadLabel(projects, slug, name);
    expect(from("Pantry")).toBe("Main");
    expect(from("Billing")).toBe("Billing");
    expect(from("Old")).toBe("Old");
    // Removed, or renamed since; and another project's Main is not this one's.
    expect(from("Pantry", [pantryBilling, reminders, ledgerSolo])).toBe("Pantry");
    expect(from("Ledger")).toBe("Ledger");
    // Two have the name: neither is picked.
    expect(from("Billing", [...all, { ...pantryBilling, slug: "pantry-billing-2" }])).toBe("Billing");
    // What came from another thread never came from the one it is read in.
    expect(from("Pantry", all, "pantry")).toBe("Pantry");
    expect(from("Pantry", [])).toBe("Pantry");
  });

  it("names one thread for each store that goes with the threads removed, judged by the store alone", () => {
    const main = { ...pantryMain, storeId: 1 };
    const billing = { ...pantryBilling, storeId: 1 };
    const old = { ...pantryOld, storeId: 1 };
    const legacy = { ...thread("pantry-legacy", "Legacy", "paused", "/work/pantry", wsPantry), storeId: 2 };
    const slugs = (projects: ProjectView[], targets: ProjectView[]) => storesLeaving(projects, targets).map((one) => one.slug);

    expect(slugs([main, billing, legacy], [billing])).toEqual([]);
    // An archived thread keeps the store as well as one in use.
    expect(slugs([main, old, legacy], [main])).toEqual([]);
    // Alone in its store, whatever else the project has.
    expect(slugs([main, billing, legacy], [legacy])).toEqual(["pantry-legacy"]);
    expect(slugs([main, billing, old, legacy], [main, billing, old, legacy])).toEqual(["pantry", "pantry-legacy"]);
    expect(slugs([main, billing, legacy], [main, legacy])).toEqual(["pantry-legacy"]);
    // Threads the host names no store of are never taken to share one.
    expect(slugs([pantryMain, pantryBilling], [pantryMain])).toEqual(["pantry"]);
    expect(slugs([pantryMain, pantryBilling], [pantryMain, pantryBilling])).toEqual(["pantry", "pantry-billing"]);
  });

  it("prefers a sibling thread of the same parent when archiving one thread", () => {
    const pantryClosed = thread("pantry-closed", "Docs", "closed", "/work/pantry", wsPantry);
    const pantryPaused = thread("pantry-paused", "Ops", "paused", "/work/pantry", wsPantry);
    const otherActive = thread("other", "Other", "active", "/work/other", { id: 9, name: "Other" });

    // Even when another parent has an active thread, archiving one thread prefers its closed/paused sibling first.
    expect(nextProjectAfterArchive([otherActive, pantryBilling, pantryClosed], "pantry-billing")).toBe("pantry-closed");
    expect(nextProjectAfterArchive([otherActive, pantryBilling, pantryClosed, pantryPaused], "pantry-billing")).toBe("pantry-paused");
    expect(nextProjectAfterArchive([otherActive, pantryMain, pantryBilling, pantryClosed], "pantry-billing")).toBe("pantry");
    // When all siblings are archived (or archiving the whole parent), falls back to another parent's liveliest thread.
    expect(nextProjectAfterArchive([otherActive, pantryBilling, pantryOld], "pantry-billing")).toBe("other");
    expect(nextProjectAfterArchive([otherActive, pantryMain, pantryBilling], "pantry", ["pantry-billing"])).toBe("other");
  });

  it("preserves parent workspace name when a sole remaining thread has a different name from its workspace", () => {
    const soleDiff = [pantryBilling, ledgerSolo];
    expect(hasSiblingThreads(soleDiff, pantryBilling)).toBe(false);
    expect(projectTitle(pantryBilling)).toBe("Pantry / Billing");
    expect(projectSaid(soleDiff, pantryBilling)).toBe("Pantry / Billing");
    // The default thread keeps its Main label.
    expect(projectTitle(ledgerSolo)).toBe("Ledger / Main");
    expect(projectSaid(soleDiff, ledgerSolo)).toBe("Ledger / Main");
    // Slug suffix still appears when another parent shares the folder.
    expect(projectSaid([...soleDiff, kitchenOtherParent], pantryBilling)).toBe("Pantry / Billing (pantry-billing)");
  });

  it("prefers a remaining non-archived sibling thread in projectToShow when preferredWorkspaceId is provided", () => {
    const otherActive = thread("other", "Other", "active", "/work/other", { id: 9, name: "Other" });
    const pantryPaused = thread("pantry-paused", "Ops", "paused", "/work/pantry", wsPantry);

    // Closed sibling wins over unrelated active project.
    expect(projectToShow([otherActive, pantryBilling], "pantry-gone", null, wsPantry.id)).toBe("pantry-billing");
    // Paused sibling wins over closed sibling.
    expect(projectToShow([otherActive, pantryBilling, pantryPaused], "pantry-gone", null, wsPantry.id)).toBe("pantry-paused");
    // Active sibling wins over paused & closed siblings.
    expect(projectToShow([otherActive, pantryBilling, pantryPaused, pantryMain], "pantry-gone", null, wsPantry.id)).toBe("pantry");
    // Only archived sibling left -> falls back to unrelated active project.
    expect(projectToShow([otherActive, pantryOld], "pantry-gone", null, wsPantry.id)).toBe("other");
    // Only archived projects left anywhere -> falls back to archived.
    expect(projectToShow([pantryOld], "pantry-gone", null, wsPantry.id)).toBe("pantry-old");
  });

  it("partitions parent threads into open, archived, closable, liveliestOpen, and openGroup in host order", () => {
    const pantryPaused = thread("pantry-paused", "Ops", "paused", "/work/pantry", wsPantry);
    const pantryClosed2 = thread("pantry-docs", "Docs", "closed", "/work/pantry", wsPantry);
    const pantryOld2 = thread("pantry-older", "Older", "archived", "/work/pantry", wsPantry);
    const mixed = [pantryOld, pantryBilling, pantryPaused, pantryOld2, pantryMain, pantryClosed2];

    const full = selectParentThreads(mixed);
    expect(slugs(full.open)).toEqual(["pantry-billing", "pantry-paused", "pantry", "pantry-docs"]);
    expect(slugs(full.archived)).toEqual(["pantry-old", "pantry-older"]);
    expect(slugs(full.closable)).toEqual(["pantry-paused", "pantry"]);
    expect(full.liveliestOpen?.slug).toBe("pantry");
    expect(full.openGroup).toBe("active");

    // Without active threads, paused leads liveliestOpen and stays closable.
    const pausedAndClosed = selectParentThreads([pantryOld, pantryBilling, pantryPaused]);
    expect(slugs(pausedAndClosed.open)).toEqual(["pantry-billing", "pantry-paused"]);
    expect(slugs(pausedAndClosed.closable)).toEqual(["pantry-paused"]);
    expect(pausedAndClosed.liveliestOpen?.slug).toBe("pantry-paused");
    expect(pausedAndClosed.openGroup).toBe("paused");

    // workspaceId scopes selection to matching workspace threads and ignores other workspaces and legacy projects.
    const scoped = selectParentThreads([ledgerSolo, legacyA, pantryOld, pantryBilling, kitchenOtherParent, pantryPaused], {
      workspaceId: wsPantry.id,
    });
    expect(slugs(scoped.open)).toEqual(["pantry-billing", "pantry-paused"]);
    expect(slugs(scoped.archived)).toEqual(["pantry-old"]);
    expect(slugs(scoped.closable)).toEqual(["pantry-paused"]);
    expect(scoped.liveliestOpen?.slug).toBe("pantry-paused");
    expect(scoped.openGroup).toBe("paused");

    // Empty or all-archived inputs yield empty open/closable, null liveliestOpen, and archived openGroup.
    const onlyArchived = selectParentThreads([pantryOld, pantryOld2]);
    expect(onlyArchived.open).toEqual([]);
    expect(slugs(onlyArchived.archived)).toEqual(["pantry-old", "pantry-older"]);
    expect(onlyArchived.closable).toEqual([]);
    expect(onlyArchived.liveliestOpen).toBeNull();
    expect(onlyArchived.openGroup).toBe("archived");

    expect(selectParentThreads([])).toEqual({
      open: [],
      archived: [],
      closable: [],
      liveliestOpen: null,
      openGroup: "archived",
    });
  });
});
