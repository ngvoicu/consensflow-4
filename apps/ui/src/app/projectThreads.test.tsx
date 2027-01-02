// @vitest-environment jsdom
// Wave 4 (project-threads): Vercel-style two-level sidebar ParentCard/ThreadRow, per-host fold
// persistence over reconnect, keyboard & a11y, ThreadDialog (New & Fork), parent Rename (`workspace: true`),
// sequential parent loops, multi-thread top bar/InboxBanner/RoutinesDialog/NewProjectDialog.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { ProjectView } from "../bindings/ProjectView";
import { fixtureLink } from "../host/fixture";
import { OFFERED_SETS, ruleSetsReply } from "../host/fixtureRules";
import type { Link, LinkState } from "../host/link";
import type { UpdatesApi, UpdateSnapshot } from "../host/updates";
import { App } from "./App";
import { NewProjectDialog, RenameDialog, ThreadDialog } from "./ProjectDialogs";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const chief: MemberView = {
  name: "chief",
  role: "chief",
  harness: "claude",
  model: null,
  effort: null,
  modelName: null,
  args: [],
  paneId: null,
  running: false,
  status: null,
  unread: 0,
  held: null,
  off: "ready",
  stopped: false,
  startedOn: null,
  restartsAtRest: false,
  isConsensusCoordinator: false,
  inConsensus: false,
  switchingTo: null,
  atRest: false,
  note: null,
  availability: { state: "available" },
  tier: null,
  terminals: [],
};

const WS_PANTRY = { id: 1, name: "Pantry" };
const WS_LEDGER = { id: 2, name: "Ledger" };

/** A thread shares the store of its project's others, as one started from them does, unless `over` names its own. */
const mkProject = (slug: string, name: string, over: Partial<ProjectView> = {}): ProjectView => ({
  slug,
  name,
  dir: `/work/${(over.workspace?.name ?? name).toLowerCase()}`,
  description: null,
  paused: false,
  ...(over.workspace && { storeId: over.workspace.id }),
  ...over,
});

/** The rules each made-up thread has: its own. */
const rulesOf = (slug: string) => ({ all: `Rules of ${slug}.`, roles: [] });

function makeThreadHost(
  initial: ProjectView[],
  opts: {
    hostId?: string;
    failCalls?: Partial<Record<string, string>>;
    holdRemove?: boolean;
  } = {},
) {
  let projects = initial.map((one) => ({ ...one }));
  let since = 1;
  let change = 1;
  let hostId = opts.hostId ?? "host-1";
  const capabilities = ["update-readiness", "member-mcp"];
  const calls: Array<{ project: string | null; call: BoardCall }> = [];
  const stateListeners = new Set<() => void>();
  const eventListeners = new Set<(event: HostEvent) => void>();
  const pendingRemoves: Array<{ slug: string; finish: () => void }> = [];

  let state: LinkState = {
    kind: "connected",
    hostVersion: "test",
    since,
    host: {
      hostId,
      bootId: "boot-1",
      os: "macos",
      arch: "aarch64",
      hostname: "demo",
      homeDir: "/Users/demo",
      pathSep: "/",
      capabilities,
    },
  };

  const emitChanged = (slug: string) => {
    change += 1;
    for (const listener of eventListeners) {
      listener({ event: "boardChanged", project: slug, change, listed: true });
    }
  };

  const link: Link = {
    state: () => state,
    onState: (fn) => {
      stateListeners.add(fn);
      return () => stateListeners.delete(fn);
    },
    onEvent: (fn) => {
      eventListeners.add(fn);
      return () => eventListeners.delete(fn);
    },
    async request(req): Promise<HostResponse> {
      if (req.op !== "board") return { kind: "ok" };
      calls.push({ project: req.project, call: req.call });
      const { call } = req;
      const failKey = `${call.call}:${req.project ?? ""}`;
      if (opts.failCalls?.[failKey]) {
        return { kind: "error", code: "refused", message: opts.failCalls[failKey]! };
      }
      const of = projects.find((one) => one.slug === req.project);
      switch (call.call) {
        case "projectList":
          return { kind: "board", reply: { reply: "projects", projects: [...projects] } };
        case "show": {
          if (!of) return { kind: "error", code: "refused", message: "no such project" };
          const board: BoardView = {
            project: of,
            change,
            unreadForYou: of.inboxForYou ?? 0,
            defaultTeamDiffering: [],
            tasks: [],
            members: [chief],
          };
          return { kind: "board", reply: { reply: "board", board } };
        }
        case "routineList":
          return { kind: "board", reply: { reply: "routines", routines: [] } };
        case "inbox":
          return {
            kind: "board",
            reply: { reply: "inbox", brief: null, standing: null, more: 0, again: false, messages: [] },
          };
        case "ruleSetsList":
          return { kind: "board", reply: ruleSetsReply(OFFERED_SETS) };
        case "threadRulesGet":
          return { kind: "board", reply: { reply: "threadRules", settings: { rules: rulesOf(req.project ?? ""), blockMaxBytes: 2500, revision: "r1" }, notified: [] } };
        case "projectThreadStart": {
          if (!of) return { kind: "error", code: "refused", message: "no such project" };
          const slug = `${(of.workspace?.name ?? of.name).toLowerCase()}-${call.name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`;
          const created: ProjectView = {
            slug,
            name: call.name,
            dir: of.dir,
            description: call.description ?? null,
            paused: false,
            ...(of.workspace ? { workspace: of.workspace } : {}),
            ...(of.storeId === undefined ? {} : { storeId: of.storeId }),
            ...(call.fork ? { forkedFrom: of.slug } : {}),
          };
          projects = [...projects, created];
          emitChanged(created.slug);
          return { kind: "board", reply: { reply: "projectStarted", project: created, chief_failed: null, not_started: [] } };
        }
        case "projectRename": {
          if (!of) return { kind: "error", code: "refused", message: "no such project" };
          if (call.workspace) {
            const ws = of.workspace;
            const was = ws?.name ?? of.name;
            projects = projects.map((one) =>
              ws && one.workspace?.id === ws.id
                ? { ...one, name: one.name === was ? call.name : one.name, workspace: { ...ws, name: call.name } }
                : one,
            );
            const updated = projects.find((one) => one.slug === of.slug)!;
            emitChanged(of.slug);
            return { kind: "board", reply: { reply: "projectRenamed", project: updated, was } };
          }
          const was = of.name;
          projects = projects.map((one) => (one.slug === of.slug ? { ...one, name: call.name } : one));
          const updated = projects.find((one) => one.slug === of.slug)!;
          emitChanged(of.slug);
          return { kind: "board", reply: { reply: "projectRenamed", project: updated, was } };
        }
        case "projectClose": {
          if (!of) return { kind: "error", code: "refused", message: "no such project" };
          const now: ProjectView = { ...of, paused: true, closed: true };
          projects = projects.map((one) => (one.slug === of.slug ? now : one));
          emitChanged(of.slug);
          return { kind: "board", reply: { reply: "projectClosed", project: now, ended: [], all_ended: true } };
        }
        case "projectArchive": {
          if (!of) return { kind: "error", code: "refused", message: "no such project" };
          const now: ProjectView = { ...of, paused: true, closed: true, archived: true };
          projects = projects.map((one) => (one.slug === of.slug ? now : one));
          emitChanged(of.slug);
          return { kind: "board", reply: { reply: "projectArchived", project: now } };
        }
        case "projectRestore": {
          if (!of) return { kind: "error", code: "refused", message: "no such project" };
          const { archived: _, ...rest } = of;
          const now: ProjectView = { ...rest, paused: true, closed: true };
          projects = projects.map((one) => (one.slug === of.slug ? now : one));
          emitChanged(of.slug);
          return { kind: "board", reply: { reply: "projectRestored", project: now } };
        }
        case "nativeSpecList":
          return { kind: "board", reply: { reply: "nativeSpecs", specs: [] } };
        case "projectRemove": {
          if (!of) return { kind: "error", code: "refused", message: "no such project" };
          if (opts.holdRemove) {
            return new Promise<HostResponse>((resolve) => {
              pendingRemoves.push({
                slug: of.slug,
                finish: () => {
                  projects = projects.filter((one) => one.slug !== of.slug);
                  emitChanged(of.slug);
                  resolve({ kind: "board", reply: { reply: "projectRemoved", project: of, ended: [], all_ended: true } });
                },
              });
            });
          }
          projects = projects.filter((one) => one.slug !== of.slug);
          emitChanged(of.slug);
          return { kind: "board", reply: { reply: "projectRemoved", project: of, ended: [], all_ended: true } };
        }
        default:
          return { kind: "ok" };
      }
    },
  };

  return {
    link,
    calls,
    pendingRemoves,
    addProject(next: ProjectView) {
      projects = [...projects, next];
      emitChanged(next.slug);
    },
    setProjects(next: ProjectView[]) {
      projects = next.map((one) => ({ ...one }));
      emitChanged(next[0]?.slug ?? "pantry");
    },
    reconnect(newBootId = "boot-2") {
      state = { kind: "noHost", why: "dropped", reason: "error" };
      for (const fn of stateListeners) fn();
      since += 1;
      state = {
        kind: "connected",
        hostVersion: "test",
        since,
        host: {
          hostId,
          bootId: newBootId,
          os: "macos",
          arch: "aarch64",
          hostname: "demo",
          homeDir: "/Users/demo",
          pathSep: "/",
          capabilities,
        },
      };
      for (const fn of stateListeners) fn();
    },
    switchHost(nextHostId: string, nextProjects: ProjectView[]) {
      hostId = nextHostId;
      projects = nextProjects.map((one) => ({ ...one }));
      since += 1;
      state = {
        kind: "connected",
        hostVersion: "test",
        since,
        host: {
          hostId,
          bootId: `boot-${nextHostId}`,
          os: "macos",
          arch: "aarch64",
          hostname: nextHostId,
          homeDir: "/Users/demo",
          pathSep: "/",
          capabilities,
        },
      };
      for (const fn of stateListeners) fn();
    },
  };
}

let root: Root | null = null;
const flush = async () => {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
};
async function mount(element: React.ReactElement): Promise<HTMLElement> {
  const page = document.body.appendChild(document.createElement("div"));
  root = createRoot(page);
  await act(async () => root?.render(element));
  await flush();
  return page;
}
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  localStorage.clear();
  sessionStorage.clear();
  vi.restoreAllMocks();
});

const all = <T extends Element = HTMLElement>(selector: string, within: ParentNode = document) => [...within.querySelectorAll<T>(selector)];
const press = async (el: HTMLElement | null) => {
  if (!el) throw new Error("missing element");
  await act(async () => el.click());
  await flush();
};
const typeIn = (el: HTMLInputElement | HTMLSelectElement, value: string) => {
  const proto = el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  act(() => {
    Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(el, value);
    el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
};
const buttonText = (within: ParentNode, label: string) => {
  const found = all<HTMLButtonElement>("button", within).find((one) => one.textContent === label);
  if (!found) throw new Error(`no button "${label}"`);
  return found;
};

function openMenu(button: HTMLElement) {
  button.focus();
  act(() => {
    button.dispatchEvent(new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true }));
  });
  return all("[role=menuitem]").map((one) => one.textContent);
}

const choose = (label: string) => press(buttonText(document.querySelector("[role=menu]")!, label));
const dialogButton = (label: string) => press(buttonText(document.querySelector("dialog")!, label));
// jsdom does not synthesize the native dialog close event for Escape.
async function escapeDialog() {
  const dialog = document.querySelector("dialog")!;
  act(() => {
    if (dialog.dispatchEvent(new Event("cancel", { cancelable: true }))) dialog.dispatchEvent(new Event("close"));
  });
  await flush();
}

describe("project and thread rows in the sidebar", () => {
  const pantryMain = mkProject("pantry", "Pantry", { workspace: WS_PANTRY, description: "release work on the new sidebar", inboxForYou: 1 });
  const pantryReminders = mkProject("pantry-reminders", "reminders", { workspace: WS_PANTRY, forkedFrom: "pantry", inboxForYou: 2 });
  const pantryDocs = mkProject("pantry-docs", "Docs", { workspace: WS_PANTRY, paused: true, closed: true, inboxForYou: 5 });
  const pantryOld = mkProject("pantry-old", "Legacy", { workspace: WS_PANTRY, paused: true, closed: true, archived: true, inboxForYou: 4 });
  const ledger = mkProject("ledger", "Ledger", { workspace: WS_LEDGER, description: "single-thread wrapping description" });

  it("shows Main even when alone, with status dots, badges and a separate archived section", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders, pantryDocs, pantryOld, ledger]);
    await mount(<App link={at.link} />);

    const ledgerCard = document.querySelector<HTMLElement>('.project-parent[data-parent="ws:2"]')!;
    expect(ledgerCard.querySelector(".project-parent-name")?.textContent).toBe("Ledger");
    expect(all(".project", ledgerCard)).toHaveLength(1);
    expect(ledgerCard.querySelector('.project[data-slug="ledger"] .project-thread-name')?.textContent).toBe("Main");
    expect(ledgerCard.querySelector(".project-thread-sub")?.textContent).toBe(ledger.description);
    expect(ledgerCard.querySelector('button[aria-label="New thread in Ledger"]')).not.toBeNull();

    // Multi-thread Pantry renders one ParentCard in Active with its 3 non-archived threads; archived thread leaves into Archived fold.
    const activeParent = document.querySelector<HTMLElement>('.project-group[data-group="active"] .project-parent[data-parent="ws:1"]')!;
    expect(activeParent).not.toBeNull();
    expect(activeParent.querySelector(".project-parent-name")?.textContent).toBe("Pantry");
    // Aggregate unread sums ONLY active & paused threads (1 + 2 = 3; closed Docs=5 and archived Legacy=4 excluded!).
    expect(activeParent.querySelector(".project-parent-badge")?.textContent).toContain("3");
    // No role="tree", and no .thread* CSS class collision anywhere in the sidebar.
    expect(document.querySelector('.sidebar [role="tree"]')).toBeNull();
    expect(document.querySelector(".sidebar .thread, .sidebar .thread-body, .sidebar .thread-head")).toBeNull();

    const rows = all<HTMLElement>(".project-threads > li.project", activeParent);
    expect(rows.map((row) => row.dataset.slug)).toEqual(["pantry", "pantry-reminders", "pantry-docs"]);
    expect(rows.map((row) => row.querySelector(".project-thread-name")?.textContent)).toEqual(["Main", "reminders", "Docs"]);
    // Second line: description on Main, "Forked from Main" on reminders, nothing on Docs.
    expect(rows.map((row) => row.querySelector(".project-thread-sub")?.textContent ?? null)).toEqual([
      "release work on the new sidebar",
      "Forked from Main",
      null,
    ]);
    // Status dots carry screen-reader text (colour never alone).
    expect(rows.map((row) => row.querySelector(".project-thread-dot")?.getAttribute("data-state"))).toEqual(["waiting", "waiting", "closed"]);
    expect(rows.map((row) => row.querySelector(".project-thread-dot .visually-hidden")?.textContent)).toEqual([
      "1 waiting for you",
      "2 waiting for you",
      "closed",
    ]);
    // Active thread marked with aria-current.
    expect(rows[0]?.querySelector(".project-select")?.getAttribute("aria-current")).toBe("true");

    // Archived fold holds Pantry's archived thread under its parent's name.
    const archiveToggle = document.querySelector<HTMLButtonElement>(".projects-archive-toggle")!;
    expect(archiveToggle.textContent).toBe("Archived (1)");
    await press(archiveToggle);
    const archivedParent = document.querySelector<HTMLElement>('.project-group[data-group="archived"] .project-parent[data-parent="ws:1"]')!;
    expect(archivedParent.querySelector(".project-parent-name")?.textContent).toBe("Pantry");
    expect(all<HTMLElement>(".project", archivedParent).map((row) => row.dataset.slug)).toEqual(["pantry-old"]);

    // Top bar shows "Pantry / Main" and NO "Shared folder" badge for sibling threads!
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Pantry / Main");
    expect(document.querySelector(".session-id .project-shared")).toBeNull();

    // InboxBanner shows "Pantry / Main" and "Pantry / reminders".
    expect(all(".inbox-banner-name").map((el) => el.textContent)).toEqual(["Pantry / Main", "Pantry / reminders"]);
    expect(document.querySelector(".inbox-banner-detail")?.textContent).toBe("3 inbox items in 2 threads");

    // RoutinesDialog displays projectSaid ("Pantry / Main").
    await press(buttonText(document.querySelector(".command-bar")!, "Routines"));
    expect(document.querySelector(".routines-of")?.textContent).toBe("Pantry / Main");
  });

  it("folds with the chevron and opens the last visited thread with the name, even when folded", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders, ledger, pantryOld]);
    await mount(<App link={at.link} />);
    const heading = () => document.querySelector(".session-id h1")?.textContent;
    const toggle = document.querySelector<HTMLElement>('[aria-label="Collapse Ledger threads"]')!;
    await press(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(document.querySelector('[data-slug="ledger"]')).toBeNull();
    expect(heading()).toBe("Pantry / Main");
    await press(document.querySelector('.project[data-slug="pantry-reminders"] .project-select'));
    await press(document.querySelector('[data-parent="ws:1"] .project-parent-toggle'));
    await press(document.querySelector('[data-parent="ws:2"] .project-parent-name'));
    expect(heading()).toBe("Ledger / Main");
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    await press(document.querySelector('[data-parent="ws:1"] .project-parent-name'));
    expect(heading()).toBe("Pantry / reminders");
    await press(document.querySelector(".projects-archive-toggle"));
    await press(document.querySelector('[data-group="archived"] .project-parent-select'));
    expect(heading()).toBe("Pantry / Legacy");
    await press(document.querySelector('[data-group="active"] [data-parent="ws:1"] .project-parent-select'));
    expect(heading()).toBe("Pantry / reminders");
  });

  it("offers separate menus on a sole Main and its project, warns about deleting the project and restores focus", async () => {
    const at = makeThreadHost([ledger]);
    await mount(<App link={at.link} />);
    const parent = document.querySelector<HTMLElement>(".project-parent-select")!;
    const main = document.querySelector<HTMLElement>(".project-select")!;
    expect(openMenu(parent)).toEqual(["New thread…", "Rename project…", "Close all", "Remove project…"]);
    expect(document.querySelector(".project-menu-danger")?.textContent).toBe("Remove project…");
    await choose("Remove project…");
    expect(document.querySelector("dialog h2")?.textContent).toBe("Remove project");
    expect(document.querySelector(".remove-last-thread")).toBeNull();
    await dialogButton("Cancel");
    expect(document.activeElement).toBe(parent);

    expect(openMenu(main)).toEqual(["Thread settings…", "Fork…", "Rename thread…", "Description…", "Close", "Remove thread…"]);
    expect(document.querySelector(".project-menu-danger")?.textContent).toBe("Remove thread…");
    await choose("Remove thread…");
    expect(document.querySelector("dialog h2")?.textContent).toBe("Remove thread");
    expect(buttonText(document.querySelector("dialog")!, "Remove thread").getAttribute("aria-describedby")).toBe("remove-last-thread");
    expect(document.querySelector(".remove-last-thread")?.textContent).toContain("Removing the last thread will delete the entire project “Ledger”");
    await dialogButton("Cancel");
    expect(document.activeElement).toBe(main);
    expect(at.calls.some(({ call }) => call.call === "projectRemove")).toBe(false);

    openMenu(main);
    await choose("Fork…");
    expect(document.querySelector<HTMLInputElement>('dialog input[name="name"]')?.value).toBe("Fork of Main");
    await dialogButton("Cancel");
    openMenu(main);
    await choose("Description…");
    expect(document.querySelector("dialog h2")?.textContent).toBe("Thread description");
    await dialogButton("Cancel");
    expect(document.activeElement).toBe(main);
  });

  it("restores the New thread button after direct activation and its keyboard menu", async () => {
    const at = makeThreadHost([ledger]);
    await mount(<App link={at.link} />);
    const add = document.querySelector<HTMLElement>(".project-parent-add")!;
    openMenu(add);
    await choose("New thread…");
    await escapeDialog();
    expect(document.activeElement).toBe(add);
    await press(add);
    await escapeDialog();
    expect(document.activeElement).toBe(add);
  });

  it("restores the row after Escape from removal reached through Thread settings", async () => {
    const at = makeThreadHost([ledger]);
    await mount(<App link={at.link} />);
    const row = document.querySelector<HTMLElement>(".project-select")!;
    openMenu(row);
    await choose("Thread settings…");
    await dialogButton("Remove thread…");
    await escapeDialog();
    expect(document.activeElement).toBe(row);
  });

  it("distinguishes both Main rows and removal prompts after renaming the parent to match a child", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders]);
    await mount(<App link={at.link} />);
    const parent = document.querySelector<HTMLElement>(".project-parent-select")!;
    openMenu(parent);
    await choose("Rename project…");
    typeIn(document.querySelector<HTMLInputElement>("dialog input")!, "reminders");
    await dialogButton("Rename");
    expect(all(".project-thread-name").map((row) => row.textContent)).toEqual(["Main (pantry)", "Main (pantry-reminders)"]);
    openMenu(document.querySelector<HTMLElement>('[data-slug="pantry-reminders"] .project-select')!);
    await choose("Rename thread…");
    expect(document.querySelector("dialog .dialog-help")?.textContent).toContain("Main (pantry-reminders)");
    expect(document.querySelector<HTMLInputElement>("dialog input")?.value).toBe("Main");
    await dialogButton("Cancel");
    for (const slug of ["pantry", "pantry-reminders"]) {
      openMenu(document.querySelector<HTMLElement>(`[data-slug="${slug}"] .project-select`)!);
      expect(document.querySelector("[role=menu]")?.getAttribute("aria-label")).toBe(`reminders / Main (${slug})`);
      await choose("Remove thread…");
      expect(document.querySelector("dialog .dialog-help")?.textContent).toContain(`Remove thread Main (${slug}) from reminders?`);
      await dialogButton("Cancel");
    }
    openMenu(parent);
    await choose("Remove project…");
    expect(document.querySelector("dialog .dialog-help")?.textContent).toContain("Main (pantry) and Main (pantry-reminders)");
  });

  it("renames a sole Main independently and keeps the new label through a parent rename", async () => {
    const at = makeThreadHost([ledger]);
    await mount(<App link={at.link} />);
    openMenu(document.querySelector<HTMLElement>(".project-select")!);
    await choose("Rename thread…");
    expect(document.querySelector("dialog h2")?.textContent).toBe("Rename thread");
    const input = document.querySelector<HTMLInputElement>("dialog input")!;
    expect(input.value).toBe("Main");
    typeIn(input, "Audit");
    await dialogButton("Rename");
    expect(document.querySelector(".project-parent-name")?.textContent).toBe("Ledger");
    expect(document.querySelector(".project-thread-name")?.textContent).toBe("Audit");
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Ledger / Audit");

    openMenu(document.querySelector<HTMLElement>(".project-parent-select")!);
    await choose("Rename project…");
    const parentInput = document.querySelector<HTMLInputElement>("dialog input")!;
    expect(parentInput.value).toBe("Ledger");
    typeIn(parentInput, "Finance");
    await dialogButton("Rename");
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Finance / Audit");
    expect(at.calls.filter(({ call }) => call.call === "projectRename")).toEqual([
      { project: "ledger", call: { call: "projectRename", name: "Audit" } },
      { project: "ledger", call: { call: "projectRename", name: "Finance", workspace: true } },
    ]);
  });

  it("distinguishes App settings from Settings and identifies the sole thread in each dialog", async () => {
    const at = makeThreadHost([ledger]);
    await mount(<App link={at.link} />);
    const bar = document.querySelector(".command-bar")!;
    expect(all("button", bar).map((button) => button.getAttribute("aria-label") ?? button.textContent)).toEqual([
      "Inbox", "Team inbox", "Specs", "Memory", "Routines", "Settings", "New project", "App settings",
    ]);
    for (const [label, title] of [["Specs", "Specs"], ["Memory", "Memory"], ["Routines", "Routines"], ["Settings", "Thread settings"]] as const) {
      await press(buttonText(bar, label));
      expect(document.querySelector("dialog h2")?.textContent).toBe(title);
      expect(document.querySelector("dialog")?.textContent).toContain("Ledger / Main");
      await dialogButton("Close");
    }
    openMenu(document.querySelector<HTMLElement>(".project-select")!);
    await choose("Thread settings…");
    expect(document.querySelector("dialog h2")?.textContent).toBe("Thread settings");
    await dialogButton("Remove thread…");
    expect(document.querySelector(".remove-last-thread")?.textContent).toContain("delete the entire project “Ledger”");
    await dialogButton("Remove thread");
    expect(at.calls.filter(({ call }) => call.call === "projectRemove").map(({ project }) => project)).toEqual(["ledger"]);
    expect(document.querySelector(".project-parent")).toBeNull();
  });

  it("counts even a hidden archived sibling when deciding if removing a thread deletes the project", async () => {
    // Its own store, as a thread from before stores were shared has: only the project goes with the last one.
    const at = makeThreadHost([pantryMain, { ...pantryOld, storeId: 9 }]);
    await mount(<App link={at.link} />);
    openMenu(document.querySelector<HTMLElement>(".project-select")!);
    await choose("Remove thread…");
    expect(document.querySelector(".remove-last-thread")).toBeNull();
    expect(document.querySelector("dialog")?.textContent).toContain("Other threads in Pantry are left untouched.");
    await act(async () => at.setProjects([pantryMain]));
    expect(document.querySelector(".remove-last-thread")?.textContent).toContain("delete the entire project “Pantry”");
  });

  it("counts a hidden archived sibling as keeping the memory and specs, and stops once it is gone", async () => {
    const at = makeThreadHost([pantryMain, pantryOld]);
    await mount(<App link={at.link} />);
    openMenu(document.querySelector<HTMLElement>(".project-select")!);
    await choose("Remove thread…");
    expect(document.querySelector("dialog")?.textContent).toContain("Its memory and specs stay with the other threads that share them.");
    expect(at.calls.some(({ call }) => call.call === "nativeSpecList")).toBe(false);
    await act(async () => at.setProjects([pantryMain]));
    expect(document.querySelector("dialog [role=alert]")?.textContent).toContain("The memory and specs would now be removed too.");
    expect(buttonText(document.querySelector("dialog")!, "Remove thread").disabled).toBe(true);
  });

  it("drops Pantry's removal on a direct host change even when Report reuses its ID and Store reuses its slug", async () => {
    const at = makeThreadHost([mkProject("main", "Pantry", { workspace: WS_PANTRY })], { hostId: "a" });
    await mount(<App link={at.link} />);
    openMenu(document.querySelector<HTMLElement>(".project-select")!);
    await choose("Remove thread…");
    const stale = buttonText(document.querySelector("dialog")!, "Remove thread");
    expect(stale.disabled).toBe(false);
    expect(document.querySelector(".remove-last-thread")?.textContent).toContain("entire project “Pantry”");
    await act(async () => at.switchHost("b", [
      mkProject("other", "Report", { workspace: { id: 1, name: "Report" } }),
      mkProject("main", "Store", { workspace: { id: 2, name: "Store" } }),
    ]));
    expect(document.querySelector("dialog")).toBeNull();
    expect(document.querySelector(".status-text")?.textContent).toContain("host changed");
    await press(stale);
    expect(at.calls.filter(({ call }) => call.call === "projectRemove")).toEqual([]);
    await press(document.querySelector('[data-slug="main"] .project-select'));
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Store / Main");
  });

  it("never continues a parent removal on another host after a late first reply", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders]);
    const request = at.link.request;
    let finish!: () => void;
    const first = new Promise<void>((resolve) => { finish = resolve; });
    at.link.request = async (req) => {
      const answer = await request(req);
      if (req.op === "board" && req.call.call === "projectRemove" && req.project === "pantry") await first;
      return answer;
    };
    await mount(<App link={at.link} />);
    openMenu(document.querySelector<HTMLElement>(".project-parent-select")!);
    await choose("Remove project…");
    await dialogButton("Remove project");
    expect(document.querySelector("dialog")?.textContent).toContain("all 2 of its threads");
    await act(async () => at.switchHost("b", [pantryReminders]));
    await act(async () => finish());
    expect(at.calls.filter(({ call }) => call.call === "projectRemove").map(({ project }) => project)).toEqual(["pantry"]);
    expect(document.querySelector("dialog")).toBeNull();
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Pantry / reminders");
  });

  it("refuses a replaced non-selected thread even before the sidebar receives the new project list", async () => {
    const at = makeThreadHost([ledger, pantryMain]);
    await mount(<App link={at.link} />);
    openMenu(document.querySelector<HTMLElement>('[data-slug="pantry"] .project-select')!);
    await choose("Remove thread…");
    const request = at.link.request;
    const replacement = mkProject("pantry", "Store", { workspace: { id: 3, name: "Store" } });
    at.link.request = async (req) => req.op === "board" && req.call.call === "projectList"
      ? { kind: "board", reply: { reply: "projects", projects: [ledger, replacement] } }
      : request(req);
    await dialogButton("Remove thread");
    expect(document.querySelector("dialog [role=alert]")?.textContent).toContain("no longer in the original project");
    await act(async () => at.setProjects([ledger, replacement]));
    expect(buttonText(document.querySelector("dialog")!, "Remove thread").disabled).toBe(true);
    expect(at.calls.some(({ call }) => call.call === "projectRemove")).toBe(false);
  });

  it("reports partial completion when the next slug moves to another workspace during the first removal", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders], { holdRemove: true });
    await mount(<App link={at.link} />);
    openMenu(document.querySelector<HTMLElement>(".project-parent-select")!);
    await choose("Remove project…");
    await dialogButton("Remove project");
    await act(async () => at.setProjects([pantryMain, { ...pantryReminders, workspace: WS_LEDGER }]));
    await act(async () => at.pendingRemoves.shift()!.finish());
    await flush();
    expect(at.calls.filter(({ call }) => call.call === "projectRemove").map(({ project }) => project)).toEqual(["pantry"]);
    expect(document.querySelector(".status-text")?.textContent).toContain("Removed 1 of 2 threads");
    expect(document.querySelector(".status-text")?.textContent).toContain("no longer in the original project");
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Ledger / reminders");
  });

  it.each(["notification", "preflight"])("invalidates removal permanently after a missing target in a %s", async (source) => {
    const at = makeThreadHost([pantryMain, pantryReminders]);
    await mount(<App link={at.link} />);
    openMenu(document.querySelector<HTMLElement>('[data-slug="pantry-reminders"] .project-select')!);
    await choose("Remove thread…");
    if (source === "notification") {
      await act(async () => at.setProjects([pantryMain]));
    } else {
      const request = at.link.request;
      at.link.request = async (req) => req.op === "board" && req.call.call === "projectList"
        ? { kind: "board", reply: { reply: "projects", projects: [pantryMain] } }
        : request(req);
      await dialogButton("Remove thread");
      at.link.request = request;
    }
    await act(async () => at.setProjects([pantryMain, { ...pantryReminders, description: "Recreated" }]));
    expect(document.querySelector("dialog [role=alert]")?.textContent).toContain("no longer in the original project");
    expect(buttonText(document.querySelector("dialog")!, "Remove thread").disabled).toBe(true);
    await dialogButton("Remove thread");
    expect(at.calls.some(({ call }) => call.call === "projectRemove")).toBe(false);
  });

  it.each(["projectStart", "projectThreadStart"])("ignores a delayed %s response from a previous host", async (call) => {
    const at = makeThreadHost([ledger]);
    const request = at.link.request;
    const choices = fixtureLink({});
    let finish!: () => void;
    at.link.request = async (req) => {
      if (req.op === "board" && (req.call.call === "harnesses" || req.call.call === "models")) return choices.request(req);
      if (req.op !== "board" || req.call.call !== call) return request(req);
      await new Promise<void>((resolve) => { finish = resolve; });
      const project = mkProject("trial", "Trial", { workspace: WS_LEDGER });
      return { kind: "board", reply: { reply: "projectStarted", project, chief_failed: null, not_started: [] } };
    };
    await mount(<App link={at.link} />);
    if (call === "projectStart") {
      await press(buttonText(document.querySelector(".command-bar")!, "New project"));
      typeIn(document.querySelector<HTMLInputElement>('dialog input[name="directory"]')!, "/work/trial");
      typeIn(document.querySelector<HTMLSelectElement>('dialog select[aria-label="Harness for the Chief"]')!, "pi");
      await flush();
      await dialogButton("Start project");
    } else {
      await press(document.querySelector(".project-parent-add"));
      typeIn(document.querySelector<HTMLInputElement>('dialog input[name="name"]')!, "Trial");
      await dialogButton("Start thread");
    }
    expect(finish).toBeTypeOf("function");
    const before = at.calls.length;
    await act(async () => at.switchHost("b", [pantryMain]));
    await act(async () => finish());
    expect(at.calls.slice(before).filter(({ call }) => call.call === "show").map(({ project }) => project)).toEqual(["pantry"]);
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Pantry / Main");
    expect(document.querySelector(".status-text")).toBeNull();
  });

  it("requires a fresh confirmation if the last sibling disappears before deletion", async () => {
    // Each has a store of its own, so only the last-thread check can stop it.
    const at = makeThreadHost([pantryMain, { ...pantryOld, storeId: 9 }]);
    await mount(<App link={at.link} />);
    openMenu(document.querySelector<HTMLElement>(".project-select")!);
    await choose("Remove thread…");
    expect(document.querySelector(".remove-last-thread")).toBeNull();
    const request = at.link.request;
    at.link.request = async (req) => req.op === "board" && req.call.call === "projectList"
      ? { kind: "board", reply: { reply: "projects", projects: [pantryMain] } }
      : request(req);
    await dialogButton("Remove thread");
    expect(document.querySelector("dialog [role=alert]")?.textContent).toContain("now the last thread");
    expect(at.calls.some(({ call }) => call.call === "projectRemove")).toBe(false);
  });

  it("seeds selection and last visit from the new host even if its second thread reuses the shown slug", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders, ledger]);
    await mount(<App link={at.link} />);
    await press(document.querySelector('[data-slug="pantry-reminders"] .project-select'));
    openMenu(document.querySelector<HTMLElement>('[data-slug="pantry-reminders"] .project-select')!);
    const beta = { id: 1, name: "Beta" };
    const before = at.calls.length;
    await act(async () => at.switchHost("b", [
      mkProject("beta", "Beta", { workspace: beta }),
      mkProject("pantry-reminders", "Planning", { workspace: beta }),
      ledger,
    ]));
    expect(document.querySelector("[role=menu]")).toBeNull();
    expect(at.calls.slice(before).filter(({ call }) => call.call === "show").map(({ project }) => project)).toEqual(["beta"]);
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Beta / Main");
    await press(document.querySelector('[data-parent="ws:2"] .project-parent-select'));
    await press(document.querySelector('[data-parent="ws:1"] .project-parent-select'));
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Beta / Main");
  });

  it("names the removed and spared Report workspaces by slug even when both have two threads", async () => {
    const reports = [1, 2].flatMap((id) => {
      const workspace = { id, name: "Report" };
      return [mkProject(`report-${id}`, "Report", { workspace }), mkProject(`report-${id}-notes`, "Notes", { workspace })];
    });
    const at = makeThreadHost(reports);
    await mount(<App link={at.link} />);
    for (const id of [1, 2]) {
      openMenu(document.querySelector<HTMLElement>(`[data-parent="ws:${id}"] .project-parent-select`)!);
      await choose("Remove project…");
      expect(document.querySelector("dialog h2")?.textContent).toContain(`Report (report-${id})`);
      expect(document.querySelector("dialog .dialog-help")?.textContent).toContain(`Remove Report (report-${id}) and all 2`);
      expect(document.querySelector("dialog .shared-folder-note")?.textContent).toContain(`Report (report-${3 - id}) works in this folder too`);
      await dialogButton("Cancel");
    }
  });

  it("shows Shared folder indicator in top bar ONLY when another parent shares the folder", async () => {
    const otherParent = mkProject("kitchen", "Kitchen", {
      dir: "/work/pantry",
      workspace: { id: 9, name: "Kitchen" },
    });
    const at = makeThreadHost([pantryMain, pantryReminders, otherParent]);
    await mount(<App link={at.link} />);
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Pantry / Main");
    expect(document.querySelector(".session-id .project-shared")?.textContent).toBe("pantry · shared folder");
  });

  it("persists parent folds under latched.hostId across reconnect and remount, lights folded head over active thread, and auto-unfolds on navigation or new thread", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders, ledger], { hostId: "host-persist" });
    await mount(<App link={at.link} />);

    const parent = () => document.querySelector<HTMLElement>('.project-parent[data-parent="ws:1"]')!;
    const toggle = () => parent().querySelector<HTMLButtonElement>(".project-parent-toggle")!;
    const list = () => document.getElementById(toggle().getAttribute("aria-controls")!)!;

    // Default open.
    expect(toggle().getAttribute("aria-expanded")).toBe("true");
    expect(list().hidden).toBe(false);
    expect(list().querySelectorAll("button").length).toBeGreaterThan(0);

    // Fold Pantry while Pantry / Main is active: head lights up, dot + badge show, NO child rows rendered (keyboard unreachable).
    await press(toggle());
    expect(toggle().getAttribute("aria-expanded")).toBe("false");
    expect(parent().dataset.current).toBe("true");
    expect(parent().querySelector(".project-parent-select .project-thread-dot")?.getAttribute("data-state")).toBe("waiting");
    expect(parent().querySelector(".project-parent-select .project-thread-dot .visually-hidden")?.textContent).toBe("3 waiting for you");
    expect(list().hidden).toBe(true);
    expect(list().querySelectorAll("button, [tabindex]")).toHaveLength(0);

    // Stored under parents.folded.<latched.hostId> (NOT sessionScope).
    expect(localStorage.getItem("cf4.layout.parents.folded.host-persist")).toBe('["1"]');
    expect(Object.keys(localStorage).some((k) => k.includes("local:1:"))).toBe(false);

    // Reconnect (drop + new since & bootId): fold stays intact!
    await act(async () => at.reconnect("boot-2"));
    await flush();
    expect(toggle().getAttribute("aria-expanded")).toBe("false");
    expect(parent().dataset.current).toBe("true");

    // Full unmount + remount on same hostId: fold still restored!
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    await mount(<App link={at.link} />);
    expect(toggle().getAttribute("aria-expanded")).toBe("false");
    expect(parent().dataset.current).toBe("true");

    // Switch to Ledger, then navigate back to Pantry / reminders via InboxBanner -> auto-unfolds Pantry!
    await press(document.querySelector<HTMLElement>('.project[data-slug="ledger"] .project-select'));
    expect(toggle().getAttribute("aria-expanded")).toBe("false");
    expect(parent().dataset.current).toBeUndefined();
    await press(document.querySelector<HTMLElement>('button[aria-label="Open Pantry / reminders inbox (2)"]'));
    expect(toggle().getAttribute("aria-expanded")).toBe("true");
    expect(localStorage.getItem("cf4.layout.parents.folded.host-persist")).toBe("[]");

    // Fold again, then add a thread externally -> auto-unfolds Pantry!
    await press(toggle());
    expect(toggle().getAttribute("aria-expanded")).toBe("false");
    await act(async () => {
      at.addProject(mkProject("pantry-sync", "Sync", { workspace: WS_PANTRY }));
    });
    await flush();
    expect(toggle().getAttribute("aria-expanded")).toBe("true");

    // Prunes removed parent IDs on write.
    localStorage.setItem("cf4.layout.parents.folded.host-persist", JSON.stringify(["999"]));
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    await mount(<App link={at.link} />);
    await press(toggle());
    expect(localStorage.getItem("cf4.layout.parents.folded.host-persist")).toBe('["1"]');
  });

  it("supports keyboard context menus on rows and parent heads, and keeps focus when closing a thread inside an active parent", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders]);
    await mount(<App link={at.link} />);

    // A thread menu offers actions on just that thread.
    const remindersSelect = document.querySelector<HTMLButtonElement>('.project[data-slug="pantry-reminders"] .project-select')!;
    remindersSelect.focus();
    act(() => {
      remindersSelect.dispatchEvent(new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true }));
    });
    const menuItems = all<HTMLElement>("[role='menuitem']").map((el) => el.textContent);
    expect(menuItems).toEqual([
      "Thread settings…",
      "Fork…",
      "Rename thread…",
      "Description…",
      "Close",
      "Remove thread…",
    ]);
    // Escape closes menu and returns focus to row button.
    act(() => {
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(document.querySelector("[role='menu']")).toBeNull();
    expect(document.activeElement).toBe(remindersSelect);

    // Closing reminders while Main stays active keeps reminders in Pantry's Active card and restores focus to remindersSelect.
    const closeReminders = document.querySelector<HTMLButtonElement>('button[aria-label="Close Pantry / reminders"]')!;
    closeReminders.focus();
    await press(closeReminders);
    expect(document.querySelector('.project-group[data-group="active"] .project[data-slug="pantry-reminders"]')).not.toBeNull();
    expect(document.activeElement).toBe(document.querySelector('.project[data-slug="pantry-reminders"] .project-select'));

    // Context menu key on ParentCard toggle opens Parent menu and Escape returns focus to toggle.
    const parentToggle = document.querySelector<HTMLButtonElement>('.project-parent[data-parent="ws:1"] .project-parent-toggle')!;
    parentToggle.focus();
    act(() => {
      parentToggle.dispatchEvent(new KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }));
    });
    expect(all<HTMLElement>("[role='menuitem']").map((el) => el.textContent)).toEqual([
      "New thread…",
      "Rename project…",
      "Close all",
      "Remove project…",
    ]);
    act(() => {
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(document.activeElement).toBe(parentToggle);
  });

  it("runs Close all, Archive, and Restore sequentially from Parent menu and reports partial failure cleanly", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders, ledger], {
      failCalls: { "projectClose:pantry-reminders": "hook blocked" },
    });
    await mount(<App link={at.link} />);

    // Open Parent menu -> Close all: closes pantry, fails on pantry-reminders, stops and reports clearly.
    const parentHead = document.querySelector<HTMLElement>('.project-parent[data-parent="ws:1"] .project-parent-head')!;
    act(() => {
      parentHead.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    await press(all<HTMLElement>("[role='menuitem']").find((el) => el.textContent === "Close all")!);
    expect(at.calls.filter((c) => c.call.call === "projectClose").map((c) => c.project)).toEqual(["pantry", "pantry-reminders"]);
    expect(document.querySelector(".status-text")?.textContent).toBe("Closed 1 of 2 threads. reminders was not closed: hook blocked");

    // Once all threads in Pantry are closed, Parent menu offers Archive (not Close all).
    const allClosed = makeThreadHost([
      mkProject("pantry", "Pantry", { workspace: WS_PANTRY, paused: true, closed: true }),
      mkProject("pantry-reminders", "reminders", { workspace: WS_PANTRY, paused: true, closed: true }),
      ledger,
    ]);
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    await mount(<App link={allClosed.link} />);
    act(() => {
      document
        .querySelector<HTMLElement>('.project-parent[data-parent="ws:1"] .project-parent-head')!
        .dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    expect(all<HTMLElement>("[role='menuitem']").map((el) => el.textContent)).toEqual([
      "New thread…",
      "Rename project…",
      "Archive",
      "Remove project…",
    ]);
    await press(all<HTMLElement>("[role='menuitem']").find((el) => el.textContent === "Archive")!);
    expect(allClosed.calls.filter((c) => c.call.call === "projectArchive").map((c) => c.project)).toEqual(["pantry", "pantry-reminders"]);

    // Unfold Archived -> archived Parent menu offers Restore.
    await press(document.querySelector<HTMLElement>(".projects-archive-toggle"));
    act(() => {
      document
        .querySelector<HTMLElement>('.project-group[data-group="archived"] .project-parent[data-parent="ws:1"] .project-parent-head')!
        .dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    expect(all<HTMLElement>("[role='menuitem']").map((el) => el.textContent)).toEqual([
      "Rename project…",
      "Restore",
      "Remove project…",
    ]);
    await press(all<HTMLElement>("[role='menuitem']").find((el) => el.textContent === "Restore")!);
    expect(allClosed.calls.filter((c) => c.call.call === "projectRestore").map((c) => c.project)).toEqual(["pantry", "pantry-reminders"]);
  });
});

describe("ThreadDialog (New & Fork), Parent Rename, and NewProjectDialog parent note", () => {
  const pantryMain = mkProject("pantry", "Pantry", { workspace: WS_PANTRY });
  const pantryReminders = mkProject("pantry-reminders", "reminders", { workspace: WS_PANTRY, forkedFrom: "pantry" });

  it("creates a New thread from + copying the currently viewed thread, switches source, auto-unfolds, and selects the new thread", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders]);
    await mount(<App link={at.link} />);

    // Switch to reminders, fold Pantry, click + -> default source is currently viewed reminders!
    await press(document.querySelector<HTMLElement>('.project[data-slug="pantry-reminders"] .project-select'));
    await press(document.querySelector<HTMLElement>('.project-parent[data-parent="ws:1"] .project-parent-toggle'));
    expect(document.querySelector('.project-parent[data-parent="ws:1"] .project-parent-toggle')?.getAttribute("aria-expanded")).toBe("false");

    await press(document.querySelector<HTMLElement>('button[aria-label="New thread in Pantry"]'));
    const dialog = document.querySelector<HTMLElement>("dialog")!;
    expect(dialog.querySelector("h2")?.textContent).toBe("New thread");
    const sourceSelect = dialog.querySelector<HTMLSelectElement>('select[name="source"]')!;
    expect(sourceSelect.value).toBe("pantry-reminders");
    expect(dialog.querySelector(".project-thread-summary")?.textContent).toBe(
      "Copies team composition and thread settings from reminders, with the rules picked above. Shares memory and specs with reminders." +
        "Starts with fresh sessions, and with no tasks, messages, history or routines.",
    );
    expect(dialog.textContent).toContain("Shared folder.");
    expect(dialog.textContent).toContain("no copies, clones, or git worktrees");

    const rulesPick = dialog.querySelector<HTMLSelectElement>('select[name="rules"]')!;
    expect(rulesPick.selectedOptions[0]?.textContent).toBe("Same as reminders");

    // Switch source to Main, enter name & description, submit: the rules are Main's with it, as the host copies them.
    typeIn(sourceSelect, "pantry");
    expect(rulesPick.selectedOptions[0]?.textContent).toBe("Same as Main");
    expect(buttonText(dialog, "Start thread").disabled).toBe(true);
    typeIn(dialog.querySelector<HTMLInputElement>('input[name="name"]')!, "Billing");
    typeIn(dialog.querySelector<HTMLInputElement>('input[name="description"]')!, "Invoice pipeline");
    await press(buttonText(dialog, "Start thread"));

    expect(at.calls.filter((c) => c.call.call === "projectThreadStart")).toEqual([
      { project: "pantry", call: { call: "projectThreadStart", name: "Billing", description: "Invoice pipeline", fork: false } },
    ]);
    // Parent auto-unfolded, switched to the new thread, and announced with workspace context!
    expect(document.querySelector('.project-parent[data-parent="ws:1"] .project-parent-toggle')?.getAttribute("aria-expanded")).toBe("true");
    expect(document.querySelector('.project[data-slug="pantry-billing"]')?.getAttribute("data-current")).toBe("true");
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Pantry / Billing");
    expect(document.querySelector(".status-text")?.textContent).toBe("Pantry / Billing started.");
  });

  it("prefills Fork name, warns that routines arrive off and tasks stay in source, and sends fork: true", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders]);
    const onStarted = vi.fn();
    const onClose = vi.fn();
    const page = await mount(
      <ThreadDialog
        bridge={at.link}
        mode="fork"
        source={pantryMain}
        sources={[pantryMain, pantryReminders]}
        onStarted={onStarted}
        onClose={onClose}
      />,
    );

    expect(page.querySelector("h2")?.textContent).toBe("Fork thread");
    const nameInput = page.querySelector<HTMLInputElement>('input[name="name"]')!;
    expect(nameInput.value).toBe("Fork of Main");
    expect(nameInput.maxLength).toBe(100);
    expect(page.querySelector<HTMLInputElement>('input[name="description"]')?.maxLength).toBe(200);
    const summary = (source: string) =>
      `Copies team, routines and rules from ${source}, and shares memory and specs with it.` +
      `The Chief and the Consensus Coordinator keep what was said in ${source} as read-only history and start in fresh sessions. ` +
      `Routines arrive switched off. Tasks and messages stay in ${source}.`;
    expect(page.querySelector(".project-thread-summary")?.textContent).toBe(summary("Main"));
    // A fork has its source's rules: none are picked, and none are sent below.
    expect(page.querySelector('select[name="rules"]')).toBeNull();
    expect(page.textContent).toContain("Shared folder.");

    // Switching source updates unedited Fork default name and copy summary.
    typeIn(page.querySelector<HTMLSelectElement>('select[name="source"]')!, "pantry-reminders");
    expect(nameInput.value).toBe("Fork of reminders");
    expect(page.querySelector(".project-thread-summary")?.textContent).toBe(summary("reminders"));

    await press(buttonText(page, "Fork thread"));
    expect(at.calls.filter((c) => c.call.call === "projectThreadStart")).toEqual([
      { project: "pantry-reminders", call: { call: "projectThreadStart", name: "Fork of reminders", fork: true } },
    ]);
    expect(onStarted).toHaveBeenCalledOnce();
    expect(onStarted.mock.calls[0]?.[1]).toBe("Pantry / Fork of reminders started.");
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("supports workspace: true in RenameDialog, prefilling workspace.name and comparing reply.was against workspace.name", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders]);
    const said: string[] = [];
    const onClose = vi.fn();

    // Parent rename invoked via pantryReminders (whose project.name is "reminders", NOT "Pantry"!).
    const page = await mount(
      <RenameDialog
        bridge={at.link}
        project={pantryReminders}
        workspace
        onSaid={(words) => said.push(words)}
        onClose={onClose}
      />,
    );
    const input = page.querySelector<HTMLInputElement>("input")!;
    expect(input.value).toBe("Pantry");
    typeIn(input, "Larder");
    await press(buttonText(page, "Rename"));

    expect(at.calls.filter((c) => c.call.call === "projectRename")).toEqual([
      { project: "pantry-reminders", call: { call: "projectRename", name: "Larder", workspace: true } },
    ]);
    // Compared reply.was ("Pantry") against reply.project.workspace.name ("Larder"), NOT reply.project.name ("reminders")!
    expect(said).toEqual(["Pantry is now Larder."]);

    // Same-name parent rename reports keeps its name (even though project.name is "reminders").
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    const sameHost = makeThreadHost([pantryMain, pantryReminders]);
    const sameSaid: string[] = [];
    const page2 = await mount(
      <RenameDialog
        bridge={sameHost.link}
        project={pantryReminders}
        workspace
        onSaid={(words) => sameSaid.push(words)}
        onClose={vi.fn()}
      />,
    );
    await press(buttonText(page2, "Rename"));
    expect(sameSaid).toEqual(["Pantry keeps its name."]);

    // A plain thread rename says nothing of the workspace.
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    const threadHost = makeThreadHost([pantryMain, pantryReminders]);
    const threadSaid: string[] = [];
    const page3 = await mount(
      <RenameDialog
        bridge={threadHost.link}
        project={pantryReminders}
        onSaid={(words) => threadSaid.push(words)}
        onClose={vi.fn()}
      />,
    );
    expect(page3.querySelector("h2")?.textContent).toBe("Rename thread");
    const tInput = page3.querySelector<HTMLInputElement>("input")!;
    expect(tInput.value).toBe("reminders");
    typeIn(tInput, "nudges");
    await press(buttonText(page3, "Rename"));
    expect(threadHost.calls.filter((c) => c.call.call === "projectRename")).toEqual([
      { project: "pantry-reminders", call: { call: "projectRename", name: "nudges" } },
    ]);
    expect(threadSaid).toEqual(["reminders is now nudges."]);
  });

  it("calls Main by that name wherever a fork shows what came from it: Memory, Specs, and the Chief's and the Coordinator's History", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders]);
    const request = at.link.request;
    const came = { handle: "M-1", kind: "finding", topic: "risk", author: "w1", authorRole: "worker", createdAtMs: 1, summary: "Said in Main", basis: "observed", limitation: "none_stated", originThread: "Pantry" } as const;
    const progress = { criteriaTotal: 0, criteriaAccepted: 0, criteriaRecheck: 0, tasksTotal: 0, tasksFinished: 0, tasksActive: 0, tasksCancelled: 0 };
    const spec = { slug: "auth", title: "Auth", status: "active", priority: "high", objective: "", progress, createdAtMs: 1, updatedAtMs: 1 } as const;
    at.link.request = async (req) => {
      const answer = await request(req);
      if (req.op !== "board") return answer;
      switch (req.call.call) {
        case "show":
          if (answer.kind === "board" && answer.reply.reply === "board") {
            const { board } = answer.reply;
            const lead: MemberView = { ...chief, name: "lead", role: "counsel", isConsensusCoordinator: true };
            return { kind: "board", reply: { reply: "board", board: { ...board, members: [...board.members, lead] } } };
          }
          return answer;
        case "memorySearch":
          return { kind: "board", reply: { reply: "memorySearch", hits: [{ record: { ...came, origin: "finish", scope: "task" }, matchedTerms: [] }], total_matched: 1, truncated: false } };
        case "nativeSpecList":
          return { kind: "board", reply: { reply: "nativeSpecs", specs: [spec] } };
        case "nativeSpecGet":
          return { kind: "board", reply: { reply: "nativeSpec", spec: { ...spec, revision: 1, bodyMd: "", milestones: [], criteria: [], linkedTasks: [], linkedMemory: [came] } } };
        case "history":
          return { kind: "board", reply: { reply: "history", text: "", page: 1, pages: 1, items: [{ id: "h", kind: "notice", text: "── claude ──", meta: { originThread: "Pantry" } }] } };
        default:
          return answer;
      }
    };
    await mount(<App link={at.link} />);
    await press(document.querySelector<HTMLElement>('.project[data-slug="pantry-reminders"] .project-select'));
    const bar = document.querySelector(".command-bar")!;

    await press(buttonText(bar, "Memory"));
    await flush();
    expect(document.querySelector("dialog .memory-entry-meta")?.textContent).toContain("from Main");
    await press(buttonText(document.querySelector("dialog")!, "Close"));

    await press(buttonText(bar, "Specs"));
    await flush();
    expect(document.querySelector('dialog [data-provenance="thread"]')?.textContent).toBe("from Main");
    await press(buttonText(document.querySelector("dialog")!, "Close"));

    for (const column of ["chief", "counsel"]) {
      await press(buttonText(document.querySelector(`[data-column="${column}"]`)!, "History"));
      await flush();
      expect(document.querySelector("dialog .history-notice-pill")?.textContent).toBe("before the fork, in Main");
      await press(document.querySelector<HTMLElement>('dialog [aria-label="Close history"]'));
    }
  });

  it("reads the open Specs again as the board of its thread changes", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders]);
    await mount(<App link={at.link} />);
    await press(buttonText(document.querySelector(".command-bar")!, "Specs"));
    const reads = () => at.calls.filter(({ project, call }) => project === "pantry" && call.call === "nativeSpecList").length;
    expect(reads()).toBe(1);
    await act(async () => at.setProjects([pantryMain, pantryReminders]));
    await flush();
    expect(reads()).toBe(2);
  });

  it("references parent projects in NewProjectDialog shared-folder note and suggests starting a thread instead", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders]);
    const page = await mount(
      <NewProjectDialog
        bridge={at.link}
        existingProjects={[pantryMain, pantryReminders]}
        onStarted={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    typeIn(page.querySelector<HTMLInputElement>('input[name="directory"]')!, "/work/pantry");
    const note = page.querySelector(".shared-folder-note")?.textContent?.replace(/\s+/g, " ") ?? "";
    expect(note).toContain("Pantry (2 threads) already works in this folder.");
    expect(note).toContain("For other work in the same project, start a thread instead.");
  });
});

describe("Blind-review UI hardening (P2-2, P2-3, P2-4, P3-3, P3-4, P3-5)", () => {
  const pantryMain = mkProject("pantry", "Pantry", { workspace: WS_PANTRY });
  const pantryReminders = mkProject("pantry-reminders", "reminders", { workspace: WS_PANTRY });
  const pantryDocs = mkProject("pantry-docs", "Docs", { workspace: WS_PANTRY, paused: true, closed: true });
  const pantryOld = mkProject("pantry-old", "Legacy", { workspace: WS_PANTRY, paused: true, closed: true, archived: true });
  const ledger = mkProject("ledger", "Ledger", { workspace: WS_LEDGER });

  it("P2-2: freezes multi-thread Remove targets, keeps dialog open when shown thread removes first, and uses identity-safe closeDialog", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders, pantryDocs, ledger], { holdRemove: true });
    let openUpdatesDialog: (() => void) | undefined;
    const idleSnapshot: UpdateSnapshot = {
      installKind: { kind: "devOrCandidate", reason: "test" },
      currentVersion: "1.0.0",
      channel: "stable",
      preferenceProblem: null,
      pollingEnabled: false,
      autoPoll: false,
      inAppSupported: false,
      lastCheckedMs: null,
      backoffUntilMs: null,
      swapped: false,
      phase: { kind: "idle", upToDateVersion: null },
    };
    const updates: UpdatesApi = {
      snapshot: async () => idleSnapshot,
      check: async () => idleSnapshot,
      setChannel: async () => idleSnapshot,
      keepChannel: async () => idleSnapshot,
      download: async () => idleSnapshot,
      install: async () => idleSnapshot,
      pauseAndInstall: async () => idleSnapshot,
      readiness: async () => ({
        running: true,
        hostVersion: "1.0.0",
        minProtocol: 1,
        maxProtocol: 1,
        wantedVersion: "1.0.0",
        plan: null,
        readiness: { supported: false, error: null, activeTurns: 0, blockers: [], openProjects: [] },
      }),
      takeResumeNotice: async () => null,
      openPage: async () => undefined,
      onChanged: () => () => undefined,
      onOpenDialog: (fn) => {
        openUpdatesDialog = fn;
        return () => undefined;
      },
      onResumeNotice: () => () => undefined,
    };

    await mount(<App link={at.link} updates={updates} />);
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Pantry / Main");

    // Open multi-thread Remove dialog from Parent menu while Main is the shown thread.
    act(() => {
      document
        .querySelector<HTMLElement>('.project-parent[data-parent="ws:1"] .project-parent-head')!
        .dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    await press(all<HTMLElement>("[role='menuitem']").find((el) => el.textContent === "Remove project…")!);
    expect(document.querySelector("dialog")?.textContent).toContain("all 3 of its threads (Main, reminders and Docs)");

    // Start removing -> first projectRemove ("pantry", the shown thread) is in flight.
    await press(buttonText(document.querySelector("dialog")!, "Remove project"));
    expect(at.pendingRemoves.map((one) => one.slug)).toEqual(["pantry"]);

    // Complete removal of the shown thread "pantry" -> projects refreshes to 2 Pantry threads!
    await act(async () => at.pendingRemoves.shift()!.finish());
    await flush();

    // Dialog MUST stay open (not auto-closed) AND keep frozen "all 3 of its threads" text!
    const dialogDuring = document.querySelector("dialog");
    expect(dialogDuring).not.toBeNull();
    expect(dialogDuring?.textContent).toContain("all 3 of its threads (Main, reminders and Docs)");
    expect(at.pendingRemoves.map((one) => one.slug)).toEqual(["pantry-reminders"]);

    // Complete thread 2, then thread 3 -> all 3 removed cleanly.
    await act(async () => at.pendingRemoves.shift()!.finish());
    await flush();
    expect(at.pendingRemoves.map((one) => one.slug)).toEqual(["pantry-docs"]);

    // Simulate another dialog opening meanwhile (identity-safe closeDialog must NOT clobber it).
    await act(async () => openUpdatesDialog?.());
    await flush();
    expect(document.querySelector("dialog h2")?.textContent).toContain("Update");

    await act(async () => at.pendingRemoves.shift()!.finish());
    await flush();
    // Updates dialog stays open!
    expect(document.querySelector("dialog h2")?.textContent).toContain("Update");
  });

  it("P2-3: preserves keyboard focus on the card/parent head after Close, Close all, Archive, and Restore from menus", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders, ledger]);
    await mount(<App link={at.link} />);

    // 1. Thread menu -> Close on reminders (stays inside active Pantry) keeps focus on reminders row, NOT body.
    const remindersSelect = document.querySelector<HTMLButtonElement>('.project[data-slug="pantry-reminders"] .project-select')!;
    remindersSelect.focus();
    act(() => {
      remindersSelect.dispatchEvent(new KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }));
    });
    await press(all<HTMLElement>("[role='menuitem']").find((el) => el.textContent === "Close")!);
    expect(document.activeElement).not.toBe(document.body);
    expect(document.activeElement).toBe(document.querySelector('.project[data-slug="pantry-reminders"] .project-select'));

    // 2. Thread menu -> Close on Main (moves Pantry Active -> Closed) keeps focus on Main row in Closed, NOT body.
    const mainSelect = document.querySelector<HTMLButtonElement>('.project[data-slug="pantry"] .project-select')!;
    mainSelect.focus();
    act(() => {
      mainSelect.dispatchEvent(new KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }));
    });
    await press(all<HTMLElement>("[role='menuitem']").find((el) => el.textContent === "Close")!);
    expect(document.activeElement).not.toBe(document.body);
    expect(document.activeElement).toBe(
      document.querySelector('.project-group[data-group="closed"] .project[data-slug="pantry"] .project-select'),
    );

    // 3. Parent menu -> Close all on an Active parent (moves ParentCard Active -> Closed) keeps focus on parent toggle!
    act(() => root?.unmount());
    root = null;
    document.body.replaceChildren();
    const activeBoth = makeThreadHost([pantryMain, pantryReminders, ledger]);
    await mount(<App link={activeBoth.link} />);
    const parentToggle = document.querySelector<HTMLButtonElement>('.project-parent[data-parent="ws:1"] .project-parent-toggle')!;
    parentToggle.focus();
    act(() => {
      parentToggle.dispatchEvent(new KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }));
    });
    await press(all<HTMLElement>("[role='menuitem']").find((el) => el.textContent === "Close all")!);
    expect(document.activeElement).not.toBe(document.body);
    expect(document.activeElement).toBe(
      document.querySelector('.project-group[data-group="closed"] .project-parent[data-parent="ws:1"] .project-parent-toggle'),
    );

    // 4. Parent menu -> Archive while Archived fold is collapsed moves focus to Archived toggle (not body).
    const closedToggle = document.querySelector<HTMLButtonElement>(
      '.project-group[data-group="closed"] .project-parent[data-parent="ws:1"] .project-parent-toggle',
    )!;
    act(() => {
      closedToggle.dispatchEvent(new KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }));
    });
    await press(all<HTMLElement>("[role='menuitem']").find((el) => el.textContent === "Archive")!);
    expect(document.activeElement).not.toBe(document.body);
    expect(document.activeElement).toBe(document.querySelector(".projects-archive-toggle"));

    // 5. Unfold Archived, Parent menu -> Restore moves focus to restored parent toggle in Closed (not body).
    await press(document.querySelector<HTMLElement>(".projects-archive-toggle"));
    const archivedToggle = document.querySelector<HTMLButtonElement>(
      '.project-group[data-group="archived"] .project-parent[data-parent="ws:1"] .project-parent-toggle',
    )!;
    archivedToggle.focus();
    act(() => {
      archivedToggle.dispatchEvent(new KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }));
    });
    await press(all<HTMLElement>("[role='menuitem']").find((el) => el.textContent === "Restore")!);
    expect(document.activeElement).not.toBe(document.body);
    expect(document.activeElement).toBe(
      document.querySelector('.project-group[data-group="closed"] .project-parent[data-parent="ws:1"] .project-parent-toggle'),
    );
  });

  it("P2-4: the last remaining thread keeps its own name below its parent and in the top bar", async () => {
    const at = makeThreadHost([pantryReminders, ledger]);
    await mount(<App link={at.link} />);

    const card = document.querySelector<HTMLElement>('.project[data-slug="pantry-reminders"]')!;
    expect(card.closest(".project-parent")?.querySelector(".project-parent-name")?.textContent).toBe("Pantry");
    expect(card.querySelector(".project-thread-name")?.textContent).toBe("reminders");
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Pantry / reminders");
  });

  it("P3-3: Escape from archived parent menu returns focus specifically to the archived parent head", async () => {
    const at = makeThreadHost([pantryMain, pantryReminders, pantryOld]);
    await mount(<App link={at.link} />);

    await press(document.querySelector<HTMLElement>(".projects-archive-toggle"));
    const activeToggle = document.querySelector<HTMLButtonElement>(
      '.project-group[data-group="active"] .project-parent[data-parent="ws:1"] .project-parent-toggle',
    )!;
    const archivedToggle = document.querySelector<HTMLButtonElement>(
      '.project-group[data-group="archived"] .project-parent[data-parent="ws:1"] .project-parent-toggle',
    )!;
    expect(activeToggle).not.toBe(archivedToggle);

    archivedToggle.focus();
    act(() => {
      archivedToggle.dispatchEvent(new KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }));
    });
    expect(document.querySelector("[role='menu']")).not.toBeNull();
    act(() => {
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(document.querySelector("[role='menu']")).toBeNull();
    expect(document.activeElement).toBe(archivedToggle);
  });

  it("P3-4: removing the currently shown thread opens a remaining sibling thread first before another project", async () => {
    const closedMain = mkProject("pantry", "Pantry", { workspace: WS_PANTRY, paused: true, closed: true });
    const closedReminders = mkProject("pantry-reminders", "reminders", { workspace: WS_PANTRY, paused: true, closed: true });
    const at = makeThreadHost([ledger, closedMain, closedReminders]);
    await mount(<App link={at.link} />);

    // Select Pantry / reminders (closed), while Ledger is active.
    await press(document.querySelector<HTMLElement>('.project[data-slug="pantry-reminders"] .project-select'));
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Pantry / reminders");

    // Remove Pantry / reminders via thread menu -> must switch to sibling Pantry, NOT unrelated active Ledger!
    act(() => {
      document
        .querySelector<HTMLElement>('.project[data-slug="pantry-reminders"]')!
        .dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    await press(all<HTMLElement>("[role='menuitem']").find((el) => el.textContent === "Remove thread…")!);
    expect(document.querySelector(".remove-last-thread")).toBeNull();
    await press(buttonText(document.querySelector("dialog")!, "Remove thread"));

    expect(document.querySelector(".session-id h1")?.textContent).toBe("Pantry / Main");
    expect(document.querySelector('.project[data-slug="pantry"]')?.getAttribute("data-current")).toBe("true");

    // External disappearance of the shown thread also switches to a remaining sibling before an unrelated active project.
    const pausedDocs = mkProject("pantry-docs", "Docs", { workspace: WS_PANTRY, paused: true });
    await act(async () => {
      at.setProjects([ledger, closedMain, pausedDocs]);
    });
    await flush();
    await press(document.querySelector<HTMLElement>('.project[data-slug="pantry"] .project-select'));
    await act(async () => {
      at.setProjects([ledger, pausedDocs]);
    });
    await flush();
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Pantry / Docs");
    expect(document.querySelector('.project[data-slug="pantry-docs"]')?.getAttribute("data-current")).toBe("true");
  });

  it("P3-5: direct host switch preserves the new host's stored folds without old host slugs overwriting them", async () => {
    const wsBeta = { id: 1, name: "Beta" };
    const betaMain = mkProject("beta", "Beta", { workspace: wsBeta });
    const betaApi = mkProject("beta-api", "API", { workspace: wsBeta });

    // Host B already has parent "1" folded in localStorage.
    localStorage.setItem("cf4.layout.parents.folded.host-b", JSON.stringify(["1"]));

    const at = makeThreadHost([pantryMain, pantryReminders], { hostId: "host-a" });
    await mount(<App link={at.link} />);
    expect(document.querySelector(".session-id h1")?.textContent).toBe("Pantry / Main");

    // Switch directly from host-a to host-b (same link, no intermediate disconnect).
    await act(async () => {
      at.switchHost("host-b", [betaMain, betaApi]);
    });
    await flush();
    await flush();

    const betaToggle = document.querySelector<HTMLButtonElement>('.project-parent[data-parent="ws:1"] .project-parent-toggle')!;
    expect(betaToggle.getAttribute("aria-label")).toBe("Expand Beta threads");
    expect(betaToggle.getAttribute("aria-expanded")).toBe("false");
    expect(localStorage.getItem("cf4.layout.parents.folded.host-b")).toBe('["1"]');
  });
});
