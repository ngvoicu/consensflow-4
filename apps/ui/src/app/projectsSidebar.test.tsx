// @vitest-environment jsdom
// The list of projects in its three groups (`m-4335`): Active, Closed, and Archived folded under
// its count. A card's acts are icons; Archive and Restore move a project between Closed and
// Archived on the host, start nothing, and the window stays consistent with what it shows.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardView } from "../bindings/BoardView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { ProjectView } from "../bindings/ProjectView";
import type { TaskView } from "../bindings/TaskView";
import type { Link, LinkState } from "../host/link";
import type { MachinesApi, MachinesState } from "../host/machines";
import { App } from "./App";
import { inboxItemsOf } from "./InboxBanner";
import { tipSide } from "./ProjectsSidebar";
import { setExportSaverForTests } from "./specs/exportBundle";
import { notRunningWords } from "./words";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function () {
  this.open = true;
};

type Group = "active" | "closed" | "archived";
const listed = (slug: string, group: Group = "active", more: Partial<ProjectView> = {}): ProjectView => ({
  slug,
  name: slug,
  dir: `/work/${slug}`,
  description: null,
  paused: group !== "active",
  ...(group === "archived" ? { archived: true } : {}),
  ...more,
});

const chief: MemberView = {
  name: "chief", role: "chief", harness: "claude", model: null, effort: null, modelName: null, args: [], paneId: null, running: false, status: null,
  unread: 0, held: null, off: "paused", stopped: false, startedOn: null, restartsAtRest: false, isConsensusCoordinator: false, inConsensus: false, switchingTo: null, atRest: false, note: null,
  availability: { state: "available" as const }, tier: null, terminals: [],
};
const task: TaskView = { id: "T-1", title: "a task", brief: "", state: "backlog", assignee: null, result: null, changedAtMs: 0, routed: null };

/**
 * A host that lists `initial`, and closes, resumes, archives and restores as the real one does.
 * The link can go to another machine (`goTo`): each has its own projects and its own record of
 * what was asked of it, and an answer held on the one left is still that one's.
 */
function host(initial: ProjectView[], capabilities: string[] = ["project-archive"]) {
  let machine = { projects: initial, asked: [] as string[] };
  let change = 1;
  let can = capabilities;
  /** While holding, each change waits here, by its project, until it is let go. */
  let holding = false;
  let held: { slug: string; go: () => void }[] = [];
  const listeners = new Set<(event: HostEvent) => void>();
  const connected = (): LinkState => ({
    kind: "connected",
    hostVersion: "test",
    since: 1,
    host: { hostId: "h1", bootId: "b1", os: "macos", arch: "aarch64", hostname: "h", homeDir: "/", pathSep: "/", capabilities: can },
  });
  let state = connected();
  const become = (on: typeof machine, slug: string, group: Group): ProjectView => {
    const was = on.projects.find((one) => one.slug === slug)!;
    const { archived: _, ...rest } = was;
    const now: ProjectView = { ...rest, paused: group !== "active", closed: group !== "active", ...(group === "archived" ? { archived: true } : {}) };
    on.projects = on.projects.map((one) => (one.slug === slug ? now : one));
    change += 1;
    // Only the machine the link reaches is heard.
    if (on === machine) {
      for (const listener of listeners) listener({ event: "boardChanged", project: now.slug, change, listed: true });
    }
    return now;
  };
  const refused = (message: string): HostResponse => ({ kind: "error", code: "refused", message });
  const link: Link = {
    state: () => state,
    onState: () => () => undefined,
    onEvent: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    async request(req) {
      if (req.op !== "board") return { kind: "ok" };
      const on = machine;
      const { call } = req.call;
      const of = on.projects.find((one) => one.slug === req.project);
      if (call === "projectList") return { kind: "board", reply: { reply: "projects", projects: on.projects } };
      if (call === "show") {
        if (!of) return refused("no such project");
        const board: BoardView = { project: of, change, unreadForYou: 0, defaultTeamDiffering: [], tasks: [{ ...task, assignee: null }], members: [chief] };
        return { kind: "board", reply: { reply: "board", board } };
      }
      if (!call.startsWith("project") || !of) return { kind: "ok" };
      const { slug } = of;
      on.asked.push(`${call} ${slug}`);
      if (holding) await new Promise<void>((go) => held.push({ slug, go }));
      // Answered of the project as it is by then.
      const now = on.projects.find((one) => one.slug === slug)!;
      switch (call) {
        case "projectClose":
          // Closed already, an archived project stays archived.
          return { kind: "board", reply: { reply: "projectClosed", project: become(on, slug, now.archived ? "archived" : "closed"), ended: [], all_ended: true } };
        case "projectResume":
          return now.archived
            ? refused(`${now.name} is archived; restore it first before resuming (cf4 project restore)`)
            : { kind: "board", reply: { reply: "projectResumed", project: become(on, slug, "active"), started: [], not_started: [] } };
        case "projectArchive":
          return now.paused
            ? { kind: "board", reply: { reply: "projectArchived", project: become(on, slug, "archived") } }
            : refused(`${now.name} is active; close it first before archiving (cf4 project close)`);
        case "projectRestore":
          // Only out of Archived: a project in use stays in use.
          return { kind: "board", reply: { reply: "projectRestored", project: become(on, slug, now.paused ? "closed" : "active") } };
        default:
          return { kind: "ok" };
      }
    },
  };
  return {
    link,
    /** The changes asked of the machine the link reaches now. */
    get asked() {
      return machine.asked;
    },
    /** The link reaches another machine, with `projects` of its own and nothing yet asked of it. */
    goTo(projects: ProjectView[]) {
      machine = { projects, asked: [] };
    },
    /** The host connected to stops, or starts, saying it archives: the window is not told. */
    advertise(next: string[]) {
      can = next;
      state = connected();
    },
    /**
     * Holds the next changes. The returned function lets go those of the project `slug`, in
     * whatever order it is called; called with none, it lets every one go and holds no more.
     */
    hold() {
      holding = true;
      return (slug?: string) => {
        holding &&= slug !== undefined;
        const going = held.filter((one) => slug === undefined || one.slug === slug);
        held = held.filter((one) => !going.includes(one));
        for (const one of going) one.go();
      };
    },
  };
}

let root: Root | null = null;
const flush = () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
async function mount(at: ReturnType<typeof host>, machines?: MachinesApi) {
  root = createRoot(document.body.appendChild(document.createElement("div")));
  await act(async () => root?.render(<App link={at.link} {...(machines ? { machines } : {})} />));
  await flush();
}
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  localStorage.clear();
  sessionStorage.clear();
  setExportSaverForTests(null);
  vi.restoreAllMocks();
});

const all = <T extends Element = HTMLElement>(selector: string, within: ParentNode = document) => [...within.querySelectorAll<T>(selector)];
/**
 * The machines the window can go to: this one, and Far Box. `onSelect` is told when it goes.
 * `renamed` false keeps the connection's name as it was, as if the same one answered again.
 */
function farBox(onSelect: () => void = () => undefined, renamed = true): MachinesApi {
  let machine: MachinesState = { activeMachineId: "local", connectionGen: 1, appVersion: "4", minProtocol: 23, maxProtocol: 23, machines: [
    { id: "far", label: "Far Box", sshTarget: "me@far", runMode: "user", lastHostId: "h1", lastOs: "linux", lastArch: "x86_64", lastSeenMs: 0 },
  ] };
  return {
    list: async () => machine,
    select: async (id: string) => {
      onSelect();
      return (machine = renamed ? { ...machine, activeMachineId: id, connectionGen: machine.connectionGen + 1 } : { ...machine });
    },
  } as unknown as MachinesApi;
}
/** Chooses Far Box in the window's list of machines. */
async function goToFarBox() {
  await press(document.querySelector<HTMLElement>(".machine-trigger"), false);
  await press(all(".machine-option").find((one) => one.textContent?.includes("Far Box")) ?? null, false);
}
const groups = () => all(".sidebar .project-group").map((group) => `${group.dataset.group}: ${all(".project", group).map((card) => card.dataset.slug).join(" ")}`.trim());
const card = (slug: string) => document.querySelector<HTMLElement>(`.project[data-slug="${slug}"]`);
const tools = (slug: string) => all<HTMLButtonElement>(".project-tools button", card(slug) ?? undefined);
const labels = (slug: string) => tools(slug).map((one) => one.getAttribute("aria-label"));
const button = (label: string) => document.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!;
const toggle = () => document.querySelector<HTMLButtonElement>(".projects-archive-toggle");
const shown = () => document.querySelector(".project[data-current='true']")?.getAttribute("data-slug") ?? null;
const header = () => document.querySelector(".session-id h1")?.textContent;
const said = () => document.querySelector(".status-text")?.textContent ?? null;
/** A press as the keyboard makes it: on the control that has the keyboard. */
async function press(target: HTMLElement | null, focused = true) {
  if (!target) throw new Error("nothing to press");
  if (focused) target.focus();
  await act(async () => target.click());
  await flush();
}

describe("the list of projects, in its groups", () => {
  it("lists Active, then Closed, then Archived folded under its count, each in the host's order", async () => {
    await mount(host([listed("old", "archived"), listed("shut", "closed"), listed("live"), listed("older", "archived"), listed("live2"), listed("shut2", "closed")]));
    expect(groups()).toEqual(["active: live live2", "closed: shut shut2", "archived:"]);
    expect(all(".sidebar .project-group-name").map((name) => name.textContent)).toEqual(["Active", "Closed", "Archived (2)"]);
    // One wrapper holds every group: the folded rail floats and hides the whole list by it.
    expect(all(".sidebar .projects")).toHaveLength(1);
    expect(all(".sidebar .projects > .project-group")).toHaveLength(3);
    // Folded: its count is told, and none of its cards is there for the keyboard to reach.
    const fold = toggle()!;
    expect(fold.getAttribute("aria-expanded")).toBe("false");
    const list = document.getElementById(fold.getAttribute("aria-controls")!)!;
    expect(list.hidden).toBe(true);
    expect(list.querySelectorAll("button, [tabindex]")).toHaveLength(0);
    // The first project in use is shown, not the archived one the host lists first.
    expect(shown()).toBe("live");
    expect(header()).toBe("live");
  });

  it("lists a paused project apart from those the person closed, on a host that tells them apart", async () => {
    const projects = [listed("shut", "closed", { closed: true }), listed("rests", "closed"), listed("live")];
    await mount(host(projects, ["project-archive", "routines"]));
    expect(groups()).toEqual(["active: live", "paused: rests", "closed: shut"]);
    expect(all(".sidebar .project-group-name").map((name) => name.textContent)).toEqual(["Active", "Paused", "Closed"]);
    // Its routines may be running: it is closed before it is archived or deleted.
    expect(labels("rests")).toEqual(["Close rests", "Resume rests"]);
    expect(labels("shut")).toEqual(["Delete shut", "Archive shut", "Resume shut"]);
    act(() => root?.unmount());
    document.body.replaceChildren();
    // One from before says only that they are paused.
    await mount(host(projects));
    expect(groups()).toEqual(["active: live", "closed: shut rests"]);
    expect(labels("rests")).toEqual(["Delete rests", "Archive rests", "Resume rests"]);
  });

  it("closes a paused project from its card, which moves to Closed", async () => {
    const at = host([listed("live"), listed("rests", "closed")], ["project-archive", "routines"]);
    await mount(at);
    await press(button("Close rests"));
    expect(at.asked).toEqual(["projectClose rests"]);
    expect(groups()).toEqual(["active: live", "closed: rests"]);
  });

  it("shows only the groups that hold a project", async () => {
    await mount(host([listed("live")]));
    expect(groups()).toEqual(["active: live"]);
    expect(toggle()).toBeNull();
    act(() => root?.unmount());
    document.body.replaceChildren();
    await mount(host([]));
    expect(groups()).toEqual([]);
    expect(document.querySelector(".projects-empty")?.textContent).toBe("None yet. Start one with New project.");
  });

  it("unfolds Archived at its name and folds it again, kept nowhere but in the window", async () => {
    const at = host([listed("live"), listed("old", "archived")]);
    await mount(at);
    await press(toggle());
    expect(toggle()?.getAttribute("aria-expanded")).toBe("true");
    expect(groups()).toEqual(["active: live", "archived: old"]);
    expect(document.getElementById(toggle()!.getAttribute("aria-controls")!)!.hidden).toBe(false);
    expect([...Object.keys(localStorage), ...Object.keys(sessionStorage)].filter((key) => /archiv/i.test(key))).toEqual([]);
    await press(toggle());
    expect(toggle()?.getAttribute("aria-expanded")).toBe("false");
    expect(groups()).toEqual(["active: live", "archived:"]);
    // Opened anew, it is folded again.
    await press(toggle());
    act(() => root?.unmount());
    document.body.replaceChildren();
    await mount(at);
    expect(toggle()?.getAttribute("aria-expanded")).toBe("false");
  });

  it("folds Archived again on another machine", async () => {
    await mount(host([listed("live"), listed("old", "archived")]), farBox());
    await press(toggle());
    expect(toggle()?.getAttribute("aria-expanded")).toBe("true");
    await goToFarBox();
    expect(toggle()?.getAttribute("aria-expanded")).toBe("false");
    expect(groups()).toEqual(["active: live", "archived:"]);
  });
});

describe("a project card's acts", () => {
  it("offers each group its own, as icons named to a screen reader and by a tip", async () => {
    await mount(host([listed("live"), listed("shut", "closed"), listed("old", "archived")]));
    await press(toggle());
    expect(labels("live")).toEqual(["Close live"]);
    // Delete first and apart; Archive and Resume together after it.
    expect(labels("shut")).toEqual(["Delete shut", "Archive shut", "Resume shut"]);
    expect(tools("shut").map((one) => one.classList.contains("project-action-delete"))).toEqual([true, false, false]);
    // An archived project is restored before it is resumed: no Resume, and nothing else.
    expect(labels("old")).toEqual(["Restore old"]);
    const every = all<HTMLButtonElement>(".sidebar .project-tools button");
    expect(every.map((one) => one.dataset.tip)).toEqual(["Close", "Delete", "Archive", "Resume", "Restore"]);
    for (const one of every) {
      expect(one.type).toBe("button");
      expect(one.classList.contains("icon-button")).toBe(true);
      // The tip is the one name shown: no second one from the browser, and no words in the button.
      expect(one.hasAttribute("title")).toBe(false);
      expect(one.textContent).toBe("");
      expect(one.querySelector("svg.icon")?.getAttribute("aria-hidden")).toBe("true");
      expect(one.disabled).toBe(false);
      expect(one.hasAttribute("aria-busy")).toBe(false);
    }
    // Each act has its own drawing.
    expect(new Set(every.map((one) => one.querySelector("svg")?.innerHTML)).size).toBe(5);
  });

  it("names projects that share a folder by their slugs too, archived ones counted", async () => {
    const alpha = listed("alpha", "closed", { name: "Alpha", dir: "/work/shared" });
    const beta = listed("beta", "archived", { name: "Beta", dir: "/work/shared" });
    await mount(host([listed("solo", "active", { name: "Solo" }), alpha, beta]));
    await press(toggle());
    expect(labels("solo")).toEqual(["Close Solo"]);
    expect(labels("alpha")).toEqual(["Delete Alpha (alpha)", "Archive Alpha (alpha)", "Resume Alpha (alpha)"]);
    expect(labels("beta")).toEqual(["Restore Beta (beta)"]);
    expect(card("beta")?.querySelector(".project-shared")?.textContent).toBe("beta · shared folder");
  });

  it("asks before Delete, in its dialog, and sends nothing until then", async () => {
    const at = host([listed("live"), listed("shut", "closed")]);
    await mount(at);
    await press(button("Delete shut"));
    expect(document.querySelector("dialog")?.textContent).toContain("shut");
    expect(at.asked).toEqual([]);
    expect(groups()).toEqual(["active: live", "closed: shut"]);
  });

  it("says which act is under way, and takes no other press on that card meanwhile", async () => {
    const at = host([listed("live"), listed("shut", "closed")]);
    await mount(at);
    const release = at.hold();
    await press(button("Archive shut"));
    expect(tools("shut").map((one) => [one.dataset.tip, one.disabled, one.getAttribute("aria-busy")])).toEqual([
      ["Delete", true, null],
      ["Archiving…", true, "true"],
      ["Resume", true, null],
    ]);
    // Its name is as it was: only the tip says it is under way. Another card is as it was.
    expect(labels("shut")).toEqual(["Delete shut", "Archive shut", "Resume shut"]);
    expect(tools("live").map((one) => one.disabled)).toEqual([false]);
    await act(async () => release());
    await flush();
    expect(at.asked).toEqual(["projectArchive shut"]);
    expect(groups()).toEqual(["active: live", "archived:"]);
  });

  it("closes and resumes by the keyboard, the keyboard going with the card to its new group", async () => {
    const at = host([listed("live"), listed("live2")]);
    await mount(at);
    await press(button("Close live2"));
    expect(groups()).toEqual(["active: live", "closed: live2"]);
    expect(document.activeElement).toBe(card("live2")?.querySelector(".project-select"));
    await press(button("Resume live2"));
    expect(groups()).toEqual(["active: live live2"]);
    expect(document.activeElement).toBe(card("live2")?.querySelector(".project-select"));
    expect(at.asked).toEqual(["projectClose live2", "projectResume live2"]);
  });
});

describe("acts under way, by project", () => {
  const busy = (slug: string) => tools(slug).map((one) => [one.dataset.tip, one.disabled]);
  const banner = () => document.querySelector<HTMLElement>(".board .paused");
  const bannerButton = () => banner()?.querySelector<HTMLButtonElement>("button") ?? null;

  it("keeps each project's own under way until its own answer, whichever comes first", async () => {
    const at = host([listed("live"), listed("a", "closed"), listed("b", "closed")]);
    await mount(at);
    const release = at.hold();
    await press(button("Archive a"));
    await press(button("Archive b"));
    // The second did not give the first its buttons back: neither card takes a press.
    const archiving = [["Delete", true], ["Archiving…", true], ["Resume", true]];
    expect(busy("a")).toEqual(archiving);
    expect(busy("b")).toEqual(archiving);
    expect(busy("live")).toEqual([["Close", false]]);
    await press(button("Resume a"), false);
    expect(at.asked).toEqual(["projectArchive a", "projectArchive b"]);
    // The later one answers first: only its own card is done.
    await act(async () => release("b"));
    await flush();
    expect(groups()).toEqual(["active: live", "closed: a", "archived:"]);
    expect(busy("a")).toEqual(archiving);
    await press(button("Resume a"), false);
    await act(async () => release("a"));
    await flush();
    expect(groups()).toEqual(["active: live", "archived:"]);
    expect(toggle()?.textContent).toBe("Archived (2)");
    expect(at.asked).toEqual(["projectArchive a", "projectArchive b"]);
  });

  it("still follows a card whose move was asked for after another's that the host then refused", async () => {
    const at = host([listed("live"), listed("a", "closed"), listed("b", "closed")]);
    const answers = at.link.request;
    let refuse = () => undefined as void;
    at.link.request = async (req) => {
      if (req.op !== "board" || req.call.call !== "projectArchive" || req.project !== "a") return answers(req);
      await new Promise<void>((go) => {
        refuse = go;
      });
      return { kind: "error", code: "refused", message: "a is active; close it first before archiving (cf4 project close)" };
    };
    await mount(at);
    const release = at.hold();
    await press(button("Archive a"));
    await press(button("Archive b"));
    await act(async () => refuse());
    await flush();
    expect(said()).toBe("a is active; close it first before archiving (cf4 project close)");
    expect(busy("a")).toEqual([["Delete", false], ["Archive", false], ["Resume", false]]);
    // The keyboard was on b's card since: it goes with it, under the fold.
    await act(async () => release());
    await flush();
    expect(groups()).toEqual(["active: live", "closed: a", "archived:"]);
    expect(document.activeElement).toBe(toggle());
  });

  it("leaves another machine's project of the same slug alone, under way there or answered after the window left", async () => {
    const at = host([listed("common", "closed")]);
    await mount(at, farBox(() => at.goTo([listed("common", "closed"), listed("other", "closed")])));
    const onLocal = at.asked;
    const release = at.hold();
    await press(button("Archive common"));
    expect(busy("common")).toEqual([["Delete", true], ["Archiving…", true], ["Resume", true]]);
    expect(onLocal).toEqual(["projectArchive common"]);
    // On the other machine, its own common: nothing is under way on it.
    await goToFarBox();
    expect(groups()).toEqual(["closed: common other"]);
    expect([shown(), header()]).toEqual(["common", "common"]);
    const free = [["Delete", false], ["Archive", false], ["Resume", false]];
    expect(busy("common")).toEqual(free);
    expect([bannerButton()?.textContent, bannerButton()?.disabled]).toEqual(["Resume", false]);
    // Something of it is open, and the keyboard is somewhere.
    await press(document.querySelector<HTMLElement>(".kanban .card"), false);
    await press(all<HTMLButtonElement>(".command-bar button").find((one) => one.textContent === "Specs") ?? null, false);
    act(() => {
      card("common")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    const keyboard = card("other")!.querySelector<HTMLElement>(".project-select")!;
    keyboard.focus();
    const window = () => ({
      shown: [shown(), header()],
      groups: groups(),
      said: said(),
      drawer: document.querySelector(".drawer") !== null,
      dialog: document.querySelector("dialog") !== null,
      menu: document.querySelector(".project-menu") !== null,
      keyboard: document.activeElement === keyboard,
      tools: [busy("common"), busy("other")],
      banner: [banner()?.getAttribute("aria-label"), bannerButton()?.textContent, bannerButton()?.disabled, banner()?.querySelector(".problem")?.textContent],
    });
    const before = window();
    expect(before).toMatchObject({ shown: ["common", "common"], said: null, drawer: true, dialog: true, menu: true, keyboard: true, tools: [free, free] });
    // The machine it left answers at last: archived there, and nothing of it here.
    await act(async () => release());
    await flush();
    expect(onLocal).toEqual(["projectArchive common"]);
    expect(window()).toEqual(before);
    expect(at.asked).toEqual([]);
  });

  it("gives no one an answer of the machine it left, from the moment it leaves and however the next is named", async () => {
    // The connection chosen goes by the same name as the one left: only the leaving tells them apart.
    const at = host([listed("common", "closed"), listed("mine", "closed")]);
    await mount(at, farBox(() => at.goTo([listed("common", "closed"), listed("mine", "closed")]), false));
    const onLocal = at.asked;
    const release = at.hold();
    await press(button("Archive common"));
    await goToFarBox();
    const free = [["Delete", false], ["Archive", false], ["Resume", false]];
    expect(busy("common")).toEqual(free);
    await act(async () => release());
    await flush();
    // Archived there: this window does not go on to the next project, and shuts nothing.
    expect(onLocal).toEqual(["projectArchive common"]);
    expect([shown(), header(), said()]).toEqual(["common", "common", null]);
    expect(groups()).toEqual(["closed: common mine"]);
    expect([busy("common"), busy("mine")]).toEqual([free, free]);
    expect(at.asked).toEqual([]);
  });

  it("leaves the other machine's project alone as well when the act was asked for over the board", async () => {
    const at = host([listed("common", "closed")]);
    await mount(at, farBox(() => at.goTo([listed("common", "closed"), listed("other", "closed")])));
    const onLocal = at.asked;
    const release = at.hold();
    await press(bannerButton());
    expect(bannerButton()?.textContent).toBe("Resuming…");
    await goToFarBox();
    const resume = ["Resume", false, undefined];
    const line = () => [bannerButton()?.textContent, bannerButton()?.disabled, banner()?.querySelector(".problem")?.textContent];
    expect(line()).toEqual(resume);
    await act(async () => release());
    await flush();
    // Resumed there. Here it is closed still, and nothing is said of it.
    expect(onLocal).toEqual(["projectResume common"]);
    expect(groups()).toEqual(["closed: common other"]);
    expect([shown(), header(), said()]).toEqual(["common", "common", null]);
    expect(line()).toEqual(resume);
    expect(at.asked).toEqual([]);
  });

  it("asks once for a Restore pressed on the card and over the board at the same moment", async () => {
    const at = host([listed("live"), listed("old", "archived")]);
    await mount(at);
    await press(toggle());
    await press(card("old")!.querySelector<HTMLElement>(".project-select"), false);
    expect(bannerButton()?.textContent).toBe("Restore");
    const release = at.hold();
    // Both before the window is drawn again: neither is yet shown as under way.
    await act(async () => {
      button("Restore old").click();
      bannerButton()?.click();
    });
    expect(at.asked).toEqual(["projectRestore old"]);
    // Under way at both, wherever it was asked for.
    expect(busy("old")).toEqual([["Restoring…", true]]);
    expect([bannerButton()?.textContent, bannerButton()?.disabled, bannerButton()?.getAttribute("aria-busy")]).toEqual(["Restoring…", true, "true"]);
    await act(async () => release());
    await flush();
    expect(at.asked).toEqual(["projectRestore old"]);
    expect(groups()).toEqual(["active: live", "closed: old"]);
    expect([bannerButton()?.textContent, bannerButton()?.disabled]).toEqual(["Resume", false]);
    expect(banner()?.querySelector(".problem")).toBeNull();
  });

  it("holds the line over the board while its project's card has an act under way, and the card while the line has", async () => {
    const at = host([listed("live"), listed("shut", "closed")]);
    await mount(at);
    await press(card("shut")!.querySelector<HTMLElement>(".project-select"), false);
    const release = at.hold();
    // Archive from the card: Resume over the board waits, and is not said to be resuming.
    await press(button("Archive shut"));
    expect([bannerButton()?.textContent, bannerButton()?.disabled, bannerButton()?.getAttribute("aria-busy")]).toEqual(["Resume", true, null]);
    await act(async () => bannerButton()?.click());
    expect(at.asked).toEqual(["projectArchive shut"]);
    await act(async () => release("shut"));
    await flush();
    // The window went to the project still in use. Back on the archived one, restored from over its board.
    expect(shown()).toBe("live");
    await press(toggle());
    await press(card("shut")!.querySelector<HTMLElement>(".project-select"), false);
    await press(bannerButton());
    expect(busy("shut")).toEqual([["Restoring…", true]]);
    await act(async () => release());
    await flush();
    expect(at.asked).toEqual(["projectArchive shut", "projectRestore shut"]);
    expect(busy("shut")).toEqual([["Delete", false], ["Archive", false], ["Resume", false]]);
  });
});

describe("archiving and restoring", () => {
  it("archives a closed project that is not shown: its card goes under Archived, and the window stays where it is", async () => {
    const at = host([listed("live"), listed("shut", "closed"), listed("old", "archived")]);
    await mount(at);
    expect(shown()).toBe("live");
    await press(button("Archive shut"));
    expect(at.asked).toEqual(["projectArchive shut"]);
    expect(groups()).toEqual(["active: live", "archived:"]);
    expect(toggle()?.textContent).toBe("Archived (2)");
    expect(shown()).toBe("live");
    expect(header()).toBe("live");
    expect(said()).toBeNull();
    // The card went under the fold, and the keyboard with it: to the fold.
    expect(document.activeElement).toBe(toggle());
    expect(toggle()?.hasAttribute("data-current")).toBe(false);
  });

  it("puts the keyboard on the archived card itself where Archived is unfolded, and leaves it alone when it was elsewhere", async () => {
    await mount(host([listed("live"), listed("shut", "closed"), listed("shut2", "closed"), listed("old", "archived")]));
    await press(toggle());
    await press(button("Archive shut"));
    expect(groups()).toEqual(["active: live", "closed: shut2", "archived: shut old"]);
    expect(document.activeElement).toBe(card("shut")?.querySelector(".project-select"));
    // Pressed by a pointer that left the keyboard where it was: it is not moved.
    const elsewhere = document.querySelector<HTMLElement>(".bar-gear")!;
    elsewhere.focus();
    await press(button("Archive shut2"), false);
    expect(groups()).toEqual(["active: live", "archived: shut shut2 old"]);
    expect(document.activeElement).toBe(elsewhere);
  });

  it("archives the project shown: the window goes to the next in use, and what was open on the archived one is shut", async () => {
    const at = host([listed("live"), listed("shut", "closed"), listed("shut2", "closed")]);
    await mount(at);
    await press(card("shut2")!.querySelector<HTMLElement>(".project-select"), false);
    expect(shown()).toBe("shut2");
    // A task of it is open, and its menu.
    await press(document.querySelector<HTMLElement>(".kanban .card"), false);
    expect(document.querySelector(".drawer")).not.toBeNull();
    act(() => {
      card("shut2")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    expect(document.querySelector(".project-menu")).not.toBeNull();
    await press(button("Archive shut2"));
    expect(at.asked).toEqual(["projectArchive shut2"]);
    // The first still active, before the closed one.
    expect(shown()).toBe("live");
    expect(header()).toBe("live");
    expect(document.querySelector(".drawer")).toBeNull();
    expect(document.querySelector(".project-menu")).toBeNull();
    expect(document.querySelector(".project-state")).toBeNull();
    // None active: the first closed.
    await press(button("Close live"));
    await press(card("live")!.querySelector<HTMLElement>(".project-select"), false);
    await press(button("Archive live"));
    expect(shown()).toBe("shut");
    expect(groups()).toEqual(["closed: shut", "archived:"]);
  });

  it("shuts a dialog of the project opened while its archiving was under way", async () => {
    const at = host([listed("live"), listed("shut", "closed")]);
    await mount(at);
    await press(card("shut")!.querySelector<HTMLElement>(".project-select"), false);
    expect(document.querySelector("dialog")).toBeNull();
    const release = at.hold();
    await press(button("Archive shut"));
    await press(all<HTMLButtonElement>(".command-bar button").find((one) => one.textContent === "Specs") ?? null, false);
    expect(document.querySelector("dialog")).not.toBeNull();
    await act(async () => release());
    await flush();
    expect(shown()).toBe("live");
    expect(document.querySelector("dialog")).toBeNull();
  });

  it("stays on the archived project when every other one is archived too, and says how to bring it back", async () => {
    const at = host([listed("mine", "closed"), listed("old", "archived")]);
    await mount(at);
    expect(shown()).toBe("mine");
    await press(button("Archive mine"));
    expect(groups()).toEqual(["archived:"]);
    expect(header()).toBe("mine");
    expect(document.querySelector(".project-state")?.textContent).toBe("archived");
    // Folded over the project shown: the fold is lit.
    expect(toggle()?.dataset.current).toBe("true");
    const banner = document.querySelector("section[aria-label='This thread is archived']")!;
    expect(all("button", banner).map((one) => one.textContent)).toEqual(["Restore"]);
    expect(document.querySelector("section[aria-label='This thread is paused']")).toBeNull();
  });

  it("restores an archived project to Closed, starting nothing, the keyboard going with its card", async () => {
    const at = host([listed("live"), listed("old", "archived")]);
    await mount(at);
    await press(toggle());
    await press(button("Restore old"));
    expect(at.asked).toEqual(["projectRestore old"]);
    expect(groups()).toEqual(["active: live", "closed: old"]);
    expect(toggle()).toBeNull();
    // Closed, to be resumed by its own press: Restore resumed nothing.
    expect(labels("old")).toEqual(["Delete old", "Archive old", "Resume old"]);
    expect(document.activeElement).toBe(card("old")?.querySelector(".project-select"));
    expect(shown()).toBe("live");
  });

  it("says why when the host refuses, and moves nothing", async () => {
    const at = host([listed("live"), listed("shut", "closed")]);
    // Resumed elsewhere, and its card here not yet told: the host refuses an active project.
    const answers = at.link.request;
    at.link.request = async (req) =>
      req.op === "board" && req.call.call === "projectArchive"
        ? { kind: "error", code: "refused", message: "shut is active; close it first before archiving (cf4 project close)" }
        : answers(req);
    await mount(at);
    await press(button("Archive shut"));
    expect(said()).toBe("shut is active; close it first before archiving (cf4 project close)");
    expect(groups()).toEqual(["active: live", "closed: shut"]);
    expect(tools("shut").map((one) => [one.dataset.tip, one.disabled])).toEqual([["Delete", false], ["Archive", false], ["Resume", false]]);
  });
});

describe("an archived project, shown", () => {
  it("says Archived over its board with Restore, never Resume, and restores from there", async () => {
    const at = host([listed("live"), listed("old", "archived")]);
    await mount(at);
    await press(toggle());
    await press(card("old")!.querySelector<HTMLElement>(".project-select"), false);
    expect(shown()).toBe("old");
    expect(document.querySelector(".project-state")?.textContent).toBe("archived");
    const banner = () => document.querySelector<HTMLElement>(".board .paused");
    expect(banner()?.getAttribute("aria-label")).toBe("This thread is archived");
    expect(banner()?.querySelector(".paused-name")?.textContent).toBe("This thread is archived");
    expect(all("button", banner()!).map((one) => one.textContent)).toEqual(["Restore"]);
    // Its terminals say to restore it first, and offer no Start.
    expect(document.querySelector(".chief-col .terminal-off-what")?.textContent).toBe("Thread archived.");
    expect(document.querySelector(".chief-col .terminal-off-why")?.textContent).toBe("Restore this thread to Closed before resuming.");
    expect(all(".chief-col .terminal-card button").map((one) => one.textContent)).not.toContain("Start");
    await press(banner()!.querySelector("button"));
    expect(at.asked).toEqual(["projectRestore old"]);
    // Now closed, with Resume a press of its own. The keyboard stays on that line.
    expect(banner()?.getAttribute("aria-label")).toBe("This thread is closed");
    expect(document.querySelector(".chief-col .terminal-off-what")?.textContent).toBe("Thread closed.");
    expect(all("button", banner()!).map((one) => one.textContent)).toEqual(["Resume"]);
    expect(document.activeElement).toBe(banner());
    expect(document.querySelector(".project-state")).toBeNull();
    expect(groups()).toEqual(["active: live", "closed: old"]);
  });

  it("has its terminals say Thread archived, whatever else holds its member", () => {
    const words = ["Thread archived.", "Restore this thread to Closed before resuming."];
    expect(notRunningWords(chief, true, chief, { archived: true })).toEqual(words);
    expect(notRunningWords({ ...chief, stopped: true, off: "stopped" }, true, chief, { archived: true })).toEqual(words);
    expect(notRunningWords({ ...chief, role: "worker", tier: "standard", off: "ready" }, true, chief, { archived: true })).toEqual(words);
    // Closed and not archived: as it was.
    expect(notRunningWords(chief, true, chief)).toEqual(["Thread paused.", "Resume the thread to start this terminal."]);
  });

  it("is never among the projects whose inbox waits", () => {
    const waits = { inboxForYou: 3 };
    const projects = [listed("live", "active", waits), listed("shut", "closed", waits), listed("old", "archived", waits)];
    expect(inboxItemsOf(projects, null, true, false).map((one) => one.slug)).toEqual(["live"]);
    // Counted from its loaded board, and told archived by it before the list is.
    const board: BoardView = { project: listed("live", "archived"), change: 2, unreadForYou: 3, defaultTeamDiffering: [], tasks: [], members: [] };
    expect(inboxItemsOf(projects, board, true, false)).toEqual([]);
    // A host that said archived without paused is still not asked about.
    expect(inboxItemsOf([{ ...listed("odd", "active", waits), archived: true }], null, true, false)).toEqual([]);
  });
});

describe("a host that archives nothing", () => {
  const banner = () => document.querySelector<HTMLElement>(".board .paused");

  it("offers neither Archive nor Restore, and the rest as ever", async () => {
    const at = host([listed("live"), listed("shut", "closed")], []);
    await mount(at);
    expect(labels("live")).toEqual(["Close live"]);
    expect(labels("shut")).toEqual(["Delete shut", "Resume shut"]);
    expect(toggle()).toBeNull();
    await press(button("Resume shut"));
    expect(at.asked).toEqual(["projectResume shut"]);
    expect(groups()).toEqual(["active: live shut"]);
  });

  it("offers no Restore of a project it shows archived, on its card or over its board", async () => {
    const at = host([listed("old", "archived")], []);
    await mount(at);
    expect(header()).toBe("old");
    await press(toggle());
    expect(shown()).toBe("old");
    expect(card("old")?.querySelector(".project-tools")).toBeNull();
    // Said archived, with no act the host would not take, and no promise of one.
    expect(banner()?.getAttribute("aria-label")).toBe("This thread is archived");
    expect(banner()?.querySelectorAll("button")).toHaveLength(0);
    expect(banner()?.querySelector(".paused-words")?.textContent).toBe(
      "Kept whole, and no terminals run. Restore is not available on this host now.",
    );
    expect(document.body.textContent).not.toContain("Restore returns it");
    expect(at.asked).toEqual([]);
  });

  it("sends nothing when the host stopped archiving after the card was drawn", async () => {
    const at = host([listed("live"), listed("shut", "closed"), listed("old", "archived")]);
    await mount(at);
    await press(toggle());
    expect(labels("old")).toEqual(["Restore old"]);
    // The host connected to is asked at the press, not as it was when the card was drawn.
    at.advertise([]);
    await press(button("Archive shut"));
    expect(said()).toBe("This host does not support archiving projects. Nothing was sent.");
    expect(at.asked).toEqual([]);
    expect(groups()).toEqual(["active: live", "closed: shut", "archived: old"]);
    // Drawn again, its cards offer neither.
    expect(labels("shut")).toEqual(["Delete shut", "Resume shut"]);
    expect(card("old")?.querySelector(".project-tools")).toBeNull();
  });

  it("sends nothing from over the board either, and says so there", async () => {
    const at = host([listed("live"), listed("old", "archived")]);
    await mount(at);
    await press(toggle());
    await press(card("old")!.querySelector<HTMLElement>(".project-select"), false);
    expect(banner()?.querySelector("button")?.textContent).toBe("Restore");
    at.advertise([]);
    await press(banner()!.querySelector("button"));
    expect(at.asked).toEqual([]);
    expect(banner()?.querySelector(".problem")?.textContent).toBe("This host does not support archiving projects. Nothing was sent.");
    // Nothing was left under way: still archived, on its card and over its board.
    expect(banner()?.getAttribute("aria-label")).toBe("This thread is archived");
    expect(groups()).toEqual(["active: live", "archived: old"]);
    expect(said()).toBeNull();
  });
});

describe("a tool's tip, in the list that scrolls", () => {
  const list = { top: 100, bottom: 500 };

  it("opens over its button, and under it where the list's top would cut it", () => {
    expect(tipSide({ top: 300, bottom: 324 }, list)).toBe("above");
    // Within a few pixels of the list's top, and scrolled half out of it: no room over the button.
    expect(tipSide({ top: 104, bottom: 128 }, list)).toBe("below");
    expect(tipSide({ top: 90, bottom: 114 }, list)).toBe("below");
    // Just the room a tip takes, and just short of it.
    expect(tipSide({ top: 132, bottom: 156 }, list)).toBe("above");
    expect(tipSide({ top: 131, bottom: 155 }, list)).toBe("below");
    // At the list's foot, and half out of it: over the button, never under it.
    expect(tipSide({ top: 474, bottom: 498 }, list)).toBe("above");
    expect(tipSide({ top: 490, bottom: 514 }, list)).toBe("above");
    // A list too short for either: the side with more room.
    expect(tipSide({ top: 110, bottom: 134 }, { top: 100, bottom: 150 })).toBe("below");
    expect(tipSide({ top: 120, bottom: 144 }, { top: 100, bottom: 150 })).toBe("above");
  });

  it("is placed as its card is come to by pointer or keyboard, and again as the list scrolls", async () => {
    await mount(host([listed("live"), listed("shut", "closed")]));
    const projects = document.querySelector<HTMLElement>(".sidebar .projects")!;
    const side = (slug: string) => card(slug)?.querySelector<HTMLElement>(".project-tools")?.dataset.tipSide;
    // Nothing is laid out here: the list and each card's tools are said where they are.
    const tops = new Map<string, number>([["live", 104], ["shut", 300]]);
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const top = this === projects ? list.top : (tops.get(this.closest<HTMLElement>(".project")?.dataset.slug ?? "") ?? 0);
      const bottom = this === projects ? list.bottom : top + 24;
      return { top, bottom, left: 0, right: 0, x: 0, y: top, width: 0, height: bottom - top, toJSON: () => ({}) };
    });
    expect([side("live"), side("shut")]).toEqual([undefined, undefined]);
    // The pointer comes to the card at the list's top: its tips open under their buttons.
    act(() => {
      card("live")!.querySelector(".project-name")!.dispatchEvent(new MouseEvent("pointerover", { bubbles: true }));
    });
    expect([side("live"), side("shut")]).toEqual(["below", undefined]);
    // The keyboard comes to a tool lower down: over it.
    act(() => button("Resume shut").focus());
    expect([side("live"), side("shut")]).toEqual(["below", "above"]);
    // The list scrolls that card up to its top, under the keyboard: every card is placed again.
    tops.set("live", 60).set("shut", 103);
    act(() => {
      projects.dispatchEvent(new Event("scroll"));
    });
    expect([side("live"), side("shut")]).toEqual(["below", "below"]);
    tops.set("live", 250).set("shut", 474);
    act(() => {
      projects.dispatchEvent(new Event("scroll"));
    });
    expect([side("live"), side("shut")]).toEqual(["above", "above"]);
    // Still the style sheet's tip, named on its button.
    expect(tools("shut").map((one) => one.dataset.tip)).toEqual(["Delete", "Archive", "Resume"]);
  });
});

describe("Native Specs guard and archived Specs wiring in App", () => {
  it("guards Delete of a closed project with native specs via Export specs and delete, keeping it intact on cancel", async () => {
    const at = host([listed("live"), listed("shut", "closed")], ["project-archive", "native-specs"]);
    const baseRequest = at.link.request;
    let exportCalls = 0;
    let removeCalls = 0;
    at.link.request = async (req) => {
      if (req.op === "board" && req.project === "shut") {
        if (req.call.call === "nativeSpecList") {
          return {
            kind: "board",
            reply: {
              reply: "nativeSpecs",
              specs: [
                {
                  slug: "spec-a",
                  title: "Spec A",
                  status: "active",
                  priority: "high",
                  objective: "Obj",
                  progress: { criteriaTotal: 1, criteriaAccepted: 0, criteriaRecheck: 0, tasksTotal: 0, tasksFinished: 0, tasksActive: 0, tasksCancelled: 0 },
                  createdAtMs: 1_700_000_000_000,
                  updatedAtMs: 1_700_000_000_000,
                },
              ],
            },
          };
        }
        if (req.call.call === "nativeSpecExport") {
          exportCalls += 1;
          return {
            kind: "board",
            reply: {
              reply: "nativeSpecExport",
              bundle: {
                projectSlug: "shut",
                exportedAtMs: 1_700_000_000_000,
                specCount: 1,
                files: [{ path: "spec-a/SPEC.md", content: "# Spec A\n" }],
              },
            },
          };
        }
        if (req.call.call === "projectRemove") {
          removeCalls += 1;
        }
      }
      return baseRequest(req);
    };

    setExportSaverForTests(async () => ({ ok: false, cancelled: true }));
    await mount(at);
    await press(button("Delete shut"));
    const dialog = document.querySelector<HTMLElement>("dialog")!;
    expect(dialog.querySelector(".remove-specs-warning")?.textContent).toContain("1 host-stored native spec");
    const exportDeleteBtn = all<HTMLButtonElement>(".dialog-actions button", dialog).find(
      (b) => b.textContent === "Export specs and delete",
    );
    expect(exportDeleteBtn).toBeDefined();

    await press(exportDeleteBtn!, false);
    expect(exportCalls).toBe(1);
    expect(removeCalls).toBe(0);
    expect(dialog.textContent).toContain("Export was cancelled");
    expect(groups()).toEqual(["active: live", "closed: shut"]);
  });

  it("opens Specs dialog in read-only archived mode when viewing an archived project", async () => {
    const at = host([listed("old", "archived")], ["project-archive", "native-specs"]);
    const baseRequest = at.link.request;
    at.link.request = async (req) => {
      if (req.op === "board" && req.call.call === "nativeSpecList") {
        return {
          kind: "board",
          reply: {
            reply: "nativeSpecs",
            specs: [
              {
                slug: "spec-arch",
                title: "Archived Spec",
                status: "active",
                priority: "medium",
                objective: "Read-only",
                progress: { criteriaTotal: 1, criteriaAccepted: 0, criteriaRecheck: 0, tasksTotal: 0, tasksFinished: 0, tasksActive: 0, tasksCancelled: 0 },
                createdAtMs: 1_700_000_000_000,
                updatedAtMs: 1_700_000_000_000,
              },
            ],
          },
        };
      }
      if (req.op === "board" && req.call.call === "nativeSpecGet") {
        return {
          kind: "board",
          reply: {
            reply: "nativeSpec",
            spec: {
              slug: "spec-arch",
              title: "Archived Spec",
              status: "active",
              priority: "medium",
              objective: "Read-only",
              bodyMd: "Details.",
              milestones: [],
              criteria: [{ seq: 1, text: "Check", accepted: false, updatedAtMs: 1_700_000_000_000 }],
              linkedTasks: [],
              linkedMemory: [],
              progress: { criteriaTotal: 1, criteriaAccepted: 0, criteriaRecheck: 0, tasksTotal: 0, tasksFinished: 0, tasksActive: 0, tasksCancelled: 0 },
              createdAtMs: 1_700_000_000_000,
              updatedAtMs: 1_700_000_000_000,
            },
          },
        };
      }
      return baseRequest(req);
    };

    await mount(at);
    const specsBtn = all<HTMLButtonElement>(".command-bar button").find((b) => b.textContent === "Specs")!;
    await press(specsBtn, false);
    const dialog = document.querySelector<HTMLElement>("dialog")!;
    expect(dialog.querySelector(".ns-archived-banner")?.textContent).toContain("read-only");
    expect(dialog.querySelector<HTMLButtonElement>("button.ns-pause-btn")?.disabled).toBe(true);
    expect(dialog.querySelector<HTMLButtonElement>("button.ns-criterion-btn")?.disabled).toBe(true);
  });
});
