// @vitest-environment jsdom
// Several projects in one folder (`MPSF-04`, `MPSF-05`, `MPSF-A4`): each is a board of its own,
// told apart by its slug; the folder's files and Git are shared, and it is said. A specs folder
// two of them keep is named with who keeps it, and never refused: sharing it is the person's.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostResponse } from "../bindings/HostResponse";
import type { MemberView } from "../bindings/MemberView";
import type { ProjectView } from "../bindings/ProjectView";
import type { SpecsSettingsView } from "../bindings/SpecsSettingsView";
import type { Link, LinkState } from "../host/link";
import { App } from "./App";
import { NewProjectDialog, ProjectSettingsDialog, RemoveProjectDialog } from "./ProjectDialogs";
import {
  distinctSpecsFolder,
  normalizeSpecsFolder,
  peersSharingSpecsFolder,
  projectsInFolder,
  projectsNamed,
  sameProjectDir,
} from "./projectForms";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
// jsdom draws a dialog but does not open one as a modal.
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const SHARED = "/work/shared";

const project = (slug: string, over: Partial<ProjectView> = {}): ProjectView => ({
  slug,
  name: `${slug[0]?.toUpperCase()}${slug.slice(1)}`,
  dir: SHARED,
  description: null,
  paused: false,
  ...over,
});
const alpha = project("alpha");
const beta = project("beta");
const elsewhere = project("solo", { dir: "/work/solo" });

const member = (name: string, role: MemberView["role"]): MemberView => ({
  name,
  role,
  ownHands: false,
  tier: role === "worker" ? "standard" : null,
  backupOf: null,
  harness: "pi",
  model: null,
  effort: null,
  modelName: null,
  args: [],
  paneId: null,
  running: false,
  status: null,
  unread: 0,
  held: null,
  stopped: false,
  startedOn: null,
  restartsAtRest: false,
  switchingTo: null,
  note: null,
  terminals: [],
  off: "ready",
});
/** A board whose members go by the names every project's do. */
const boardOf = (of: ProjectView): BoardView => ({
  project: of,
  members: [member("chief", "chief"), member("w1", "worker")],
  tasks: [],
  unreadForYou: 0,
  change: 1,
});

const appSpecs = (on: boolean, folder: string | null = null): SpecsSettingsView => ({
  app: { on, folder, variant: "core" },
  applied: { on, folder: folder ?? ".specs", variant: "core" },
  specmint: { version: "3.0.1", variants: [] },
});

/**
 * A host with `listed` projects and the app's own specs: it starts, saves and removes as asked,
 * says the list changed when it did, and keeps every call with the project it was made of.
 */
function host(listed: ProjectView[], specs: SpecsSettingsView = appSpecs(true)) {
  let projects = [...listed];
  const calls: Array<{ project: string | null; call: BoardCall }> = [];
  const hearing = new Set<(event: HostEvent) => void>();
  const connected: LinkState = { kind: "connected", hostVersion: "test", since: 1 };
  const board = (reply: Extract<HostResponse, { kind: "board" }>["reply"]): HostResponse => ({ kind: "board", reply });
  const link: Link = {
    state: () => connected,
    onState: () => () => undefined,
    onEvent: (heard) => {
      hearing.add(heard);
      return () => hearing.delete(heard);
    },
    async request(request): Promise<HostResponse> {
      if (request.op !== "board") return { kind: "ok" };
      const { call } = request;
      calls.push({ project: request.project, call });
      const of = projects.find((one) => one.slug === request.project);
      switch (call.call) {
        case "projectList":
          return board({ reply: "projects", projects });
        case "show":
          return of ? board({ reply: "board", board: boardOf(of) }) : { kind: "error", code: "refused", message: "no such project" };
        case "specsGet":
          return board({ reply: "specsSettings", settings: specs });
        case "harnesses":
          return board({ reply: "harnesses", harnesses: [{ id: "pi", displayName: "Pi", installed: true, canGenerateImages: false, supportsMcp: true }] });
        case "models":
          return board({
            reply: "models",
            harness: "pi",
            listing: {
              models: [{ id: "gpt-5.6-luna", provider: "openai", label: "GPT-5.6 Luna", efforts: ["low"], defaultEffort: "low", markedDefault: true }],
              readAt: 1,
              freshness: { state: "fresh" },
              how: "pi --mode rpc",
            },
            read: "r.1",
          });
        case "projectStart":
          return board({ reply: "projectStarted", project: project("started", { dir: call.dir }), chief_failed: null, not_started: [] });
        case "projectSpecsSet":
          return board({
            reply: "projectSpecs",
            project: of ?? beta,
            effective: { on: call.on ?? specs.app.on, folder: call.folder ?? specs.applied.folder, variant: "core" },
          });
        case "projectRemove": {
          if (!of) return { kind: "error", code: "refused", message: "no such project" };
          projects = projects.filter((one) => one !== of);
          for (const heard of hearing) heard({ event: "boardChanged", project: of.slug, change: 2, listed: true });
          return board({ reply: "projectRemoved", project: of, ended: [], all_ended: true });
        }
        case "logPage":
          return board({ reply: "logPage", messages: [], has_more: false });
        default:
          return { kind: "ok" };
      }
    },
  };
  const made = (name: BoardCall["call"]) => calls.filter(({ call }) => call.call === name);
  return { link, calls, made };
}

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  localStorage.clear();
});

async function mount(element: React.ReactElement): Promise<HTMLElement> {
  const page = document.body.appendChild(document.createElement("div"));
  root = createRoot(page);
  await act(async () => root?.render(element));
  // The harnesses, their models and the app's specs are read as a dialog opens.
  await act(async () => undefined);
  return page;
}

const field = (page: HTMLElement, label: string) => {
  const found = page.querySelector<HTMLInputElement | HTMLSelectElement>(`[aria-label='${label}'], [name='${label}']`);
  if (!found) throw new Error(`no ${label}`);
  return found;
};
const set = (el: HTMLInputElement | HTMLSelectElement, value: string) => {
  const proto = el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  act(() => {
    Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(el, value);
    el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
};
const button = (within: ParentNode, words: string) => {
  const found = [...within.querySelectorAll("button")].find((one) => one.textContent === words);
  if (!found) throw new Error(`no button ${words}`);
  return found;
};
const press = async (within: ParentNode, words: string) => {
  await act(async () => button(within, words).click());
};
const words = (within: ParentNode, selector: string) => within.querySelector(selector)?.textContent?.replace(/\s+/g, " ") ?? null;
const folderNote = (page: ParentNode) => words(page, ".shared-folder-note");
const specsWarning = (page: ParentNode) => words(page, ".specs-shared-warning [role='status']");

describe("folders and specs folders, compared", () => {
  it("takes two folders for one by their letters, whatever their slashes", () => {
    expect(sameProjectDir("/work/shared", "/work/shared")).toBe(true);
    expect(sameProjectDir("/work/shared/", " /work/shared ")).toBe(true);
    expect(sameProjectDir("C:\\work\\shared\\", "C:/work/shared")).toBe(true);
    // A root keeps its slash, and is no folder under it.
    expect(sameProjectDir("/", "/")).toBe(true);
    expect(sameProjectDir("C:\\", "C:/")).toBe(true);
    expect(sameProjectDir("/", "/work")).toBe(false);
    expect(sameProjectDir("/work/shared", "/work/shared-2")).toBe(false);
    expect(sameProjectDir("/work/shared", "/work/Shared")).toBe(false);
    // Nothing typed yet is no folder: an empty field shares none.
    expect(sameProjectDir("", "")).toBe(false);
    expect(sameProjectDir("  ", "/work/shared")).toBe(false);
  });

  it("lists the projects in a folder, without the one asking", () => {
    const all = [alpha, beta, elsewhere];
    expect(projectsInFolder(all, "/work/shared/").map((one) => one.slug)).toEqual(["alpha", "beta"]);
    expect(projectsInFolder(all, SHARED, "alpha").map((one) => one.slug)).toEqual(["beta"]);
    expect(projectsInFolder(all, "/work/solo", "solo")).toEqual([]);
    expect(projectsInFolder(all, "")).toEqual([]);
  });

  it("names projects with their slugs", () => {
    expect(projectsNamed([alpha])).toBe("Alpha (alpha)");
    expect(projectsNamed([alpha, beta])).toBe("Alpha (alpha) and Beta (beta)");
    expect(projectsNamed([alpha, beta, elsewhere])).toBe("Alpha (alpha), Beta (beta) and Solo (solo)");
    // One name, two projects: the slug is what tells them apart.
    expect(projectsNamed([project("shared"), project("shared-2", { name: "Shared" })])).toBe("Shared (shared) and Shared (shared-2)");
  });

  it("takes two spellings of a specs folder for one", () => {
    expect(normalizeSpecsFolder(".specs", ".specs")).toBe(".specs");
    expect(normalizeSpecsFolder("./.specs", "docs")).toBe(".specs");
    expect(normalizeSpecsFolder(".specs/", "docs")).toBe(".specs");
    expect(normalizeSpecsFolder("././docs//specs//", ".specs")).toBe("docs/specs");
    expect(normalizeSpecsFolder("docs\\specs", ".specs")).toBe("docs/specs");
    // None written: the app's, and `.specs` when the app names none.
    expect(normalizeSpecsFolder(undefined, "docs/specs/")).toBe("docs/specs");
    expect(normalizeSpecsFolder(null, "")).toBe(".specs");
    expect(normalizeSpecsFolder("  ", " ")).toBe(".specs");
    expect(normalizeSpecsFolder("./", "")).toBe(".specs");
  });

  it("finds the peers whose specs are on in this project's specs folder", () => {
    const follows = alpha;
    const ownOn = project("beta", { specs: { on: true, folder: "docs/specs" } });
    const ownOff = project("gamma", { specs: { on: false } });
    const peers = [follows, ownOn, ownOff];
    const sharing = (on: boolean, folder: string, appOn: boolean, appFolder = ".specs") =>
      peersSharingSpecsFolder(peers, on, folder, appOn, appFolder).map((one) => one.slug);
    // The app's specs on: a peer that follows the app keeps its specs in the app's folder.
    expect(sharing(true, ".specs", true)).toEqual(["alpha"]);
    expect(sharing(true, "./.specs/", true)).toEqual(["alpha"]);
    expect(sharing(true, "docs/specs", true)).toEqual(["beta"]);
    expect(sharing(true, ".specs-own", true)).toEqual([]);
    // The app's specs off: a peer that follows it keeps none, and one with its own on still does.
    expect(sharing(true, ".specs", false)).toEqual([]);
    expect(sharing(true, "docs/specs/", false)).toEqual(["beta"]);
    // The app's folder is another: the peer that follows it is there, with the one that names it.
    expect(sharing(true, "docs/specs", true, "docs/specs")).toEqual(["alpha", "beta"]);
    // This project's own specs off: it shares no specs folder, whoever keeps one.
    expect(sharing(false, ".specs", true)).toEqual([]);
    // A peer whose specs are off shares none, though it has the same folder.
    expect(peersSharingSpecsFolder([ownOff], true, ".specs", true, ".specs")).toEqual([]);
  });

  it("offers a specs folder none of the folder's projects has, on or off", () => {
    expect(distinctSpecsFolder("beta", [alpha], ".specs")).toBe(".specs-beta");
    expect(distinctSpecsFolder("My App!", [alpha], ".specs")).toBe(".specs-my-app");
    expect(distinctSpecsFolder("", [alpha], ".specs")).toBe(".specs-project");
    const taken = [project("one", { specs: { folder: ".specs-beta" } }), project("two", { specs: { on: false, folder: ".specs-beta-2/" } })];
    expect(distinctSpecsFolder("beta", taken, ".specs")).toBe(".specs-beta-3");
  });
});

describe("a new project in a folder another works in", () => {
  const SHARED_FOLDER =
    "Shared folder. Alpha (alpha) already works in this folder. Starting another project here gives it a board, slug, team, tasks and history of its own. Files and Git in the folder stay shared on disk by design: ConsensFlow makes no copies, clones, merges or worktrees.";
  const SPECS_TOO = "The specs folder would be shared as well: see Specs below.";
  const dialog = (at: ReturnType<typeof host>, existing: ProjectView[]) =>
    mount(<NewProjectDialog bridge={at.link} existingProjects={existing} onStarted={() => undefined} onClose={() => undefined} />);
  const started = (at: ReturnType<typeof host>) => at.made("projectStart").map(({ call }) => (call.call === "projectStart" ? { dir: call.dir, specs: call.specs } : null));
  const ready = async (page: HTMLElement, dir: string) => {
    set(field(page, "directory"), dir);
    set(field(page, "Harness for the Chief"), "pi");
    await act(async () => undefined);
  };

  it("says nothing of sharing for a folder of its own", async () => {
    const at = host([alpha, elsewhere]);
    const page = await dialog(at, [alpha, elsewhere]);
    expect([folderNote(page), specsWarning(page)]).toEqual([null, null]);
    await ready(page, "/work/another");
    expect([folderNote(page), specsWarning(page)]).toEqual([null, null]);
    await press(page, "Start project");
    expect(started(at)).toEqual([{ dir: "/work/another", specs: undefined }]);
  });

  it("names the project already there and says what is shared, without refusing", async () => {
    const at = host([alpha, elsewhere]);
    const page = await dialog(at, [alpha, elsewhere]);
    // The folder as the person may write it: a slash at its end is the same folder.
    await ready(page, "/work/shared/");
    expect(page.querySelector(".project-basics + .shared-folder-note")).not.toBeNull();
    // The app's specs are on and both follow it: the note says so too, where the folder is written.
    expect(folderNote(page)).toBe(`${SHARED_FOLDER} ${SPECS_TOO}`);
    expect(folderNote(page)).not.toContain("Solo");
    // One specs folder, said in Specs with who keeps it and what may be done.
    expect(specsWarning(page)).toBe(
      "Shared specs folder. Alpha (alpha) also keeps its specs in .specs in this project folder, so these boards read and write the same specs, registry.md included. Keep sharing it on purpose, choose another Specs folder, or turn Specs off for this project: no file already on disk is moved, changed or deleted.",
    );
    // Said plainly, never in the colour of a success.
    for (const said of page.querySelectorAll(".shared-folder-note, .specs-shared-warning [role]")) {
      expect([said.getAttribute("role"), said.getAttribute("data-tone")]).toEqual(["status", "pending"]);
    }
    // The folder offered is beside what is announced, not in it: it follows the name as it is typed.
    const announced = specsWarning(page);
    expect(words(page, ".specs-shared-warning > button")).toBe("Use .specs-shared instead");
    set(field(page, "name"), "Beta");
    expect(words(page, ".specs-shared-warning > button")).toBe("Use .specs-beta instead");
    expect(specsWarning(page)).toBe(announced);
    set(field(page, "name"), "");
    // Sharing it is the person's to choose: the project starts as written, with nothing of specs sent.
    expect(button(page, "Start project").disabled).toBe(false);
    await press(page, "Start project");
    expect(started(at)).toEqual([{ dir: "/work/shared/", specs: undefined }]);
    expect(page.querySelector("[role='alert']")).toBeNull();
  });

  it("names every project in the folder", async () => {
    const at = host([alpha, beta, elsewhere]);
    const page = await dialog(at, [alpha, beta, elsewhere]);
    await ready(page, SHARED);
    expect(folderNote(page)).toContain("Alpha (alpha) and Beta (beta) already work in this folder.");
    expect(specsWarning(page)).toContain("Alpha (alpha) and Beta (beta) also keep their specs in .specs");
  });

  it("offers a specs folder of its own, named after the project, and starts with it", async () => {
    const at = host([alpha]);
    const page = await dialog(at, [alpha]);
    await ready(page, SHARED);
    // Named after the folder until the project has a name of its own.
    expect(button(page, "Use .specs-shared instead")).not.toBeNull();
    set(field(page, "name"), "Beta Board");
    await press(page, "Use .specs-beta-board instead");
    expect(field(page, "specsFolder").value).toBe(".specs-beta-board");
    expect(specsWarning(page)).toBeNull();
    // The folder is still shared, and still said; its specs folder no longer is.
    expect(folderNote(page)).toBe(SHARED_FOLDER);
    // Filling the field asked nothing of the host.
    expect(at.made("projectStart")).toEqual([]);
    await press(page, "Start project");
    expect(started(at)).toEqual([{ dir: SHARED, specs: { folder: ".specs-beta-board" } }]);
  });

  it("stops warning for a specs folder typed apart, and warns again for the shared one however it is spelled", async () => {
    const at = host([alpha]);
    const page = await dialog(at, [alpha]);
    await ready(page, SHARED);
    set(field(page, "specsFolder"), "docs/specs");
    expect(specsWarning(page)).toBeNull();
    set(field(page, "specsFolder"), "./.specs/");
    expect(specsWarning(page)).toContain("Alpha (alpha) also keeps its specs in .specs");
    set(field(page, "specsFolder"), "docs/specs");
    await press(page, "Start project");
    expect(started(at)).toEqual([{ dir: SHARED, specs: { folder: "docs/specs" } }]);
  });

  it("stops warning with specs off for this project", async () => {
    const at = host([alpha]);
    const page = await dialog(at, [alpha]);
    await ready(page, SHARED);
    expect(specsWarning(page)).not.toBeNull();
    set(field(page, "specsMode"), "off");
    expect(specsWarning(page)).toBeNull();
    expect(folderNote(page)).toBe(SHARED_FOLDER);
    await press(page, "Start project");
    expect(started(at)).toEqual([{ dir: SHARED, specs: { on: false } }]);
  });

  it("warns by what each project's specs come to: the app's off, a peer's own on", async () => {
    const own = project("alpha", { specs: { on: true, folder: "docs/specs" } });
    const follows = project("beta");
    const at = host([own, follows], appSpecs(false));
    const page = await dialog(at, [own, follows]);
    await ready(page, SHARED);
    // Both peers are in the folder; with the app's specs off this project keeps none.
    expect(folderNote(page)).toContain("Alpha (alpha) and Beta (beta) already work in this folder.");
    expect(specsWarning(page)).toBeNull();
    // On, in the app's folder: no peer's specs are on there (Beta follows the app, off).
    set(field(page, "specsMode"), "on");
    expect(specsWarning(page)).toBeNull();
    // On, in the folder Alpha's own specs are on in: Alpha is named, Beta is not.
    set(field(page, "specsFolder"), "docs/specs");
    expect(specsWarning(page)).toContain("Alpha (alpha) also keeps its specs in docs/specs");
    expect(specsWarning(page)).not.toContain("Beta");
    await press(page, "Start project");
    expect(started(at)).toEqual([{ dir: SHARED, specs: { on: true, folder: "docs/specs" } }]);
  });

  it("stops saying the folder is shared when another folder is written", async () => {
    const at = host([alpha]);
    const page = await dialog(at, [alpha]);
    await ready(page, SHARED);
    expect(folderNote(page)).not.toBeNull();
    set(field(page, "directory"), "/work/shared-2");
    expect([folderNote(page), specsWarning(page)]).toEqual([null, null]);
  });
});

describe("the settings of a project that shares its folder", () => {
  const settings = (at: ReturnType<typeof host>, of: ProjectView, all: ProjectView[]) =>
    mount(<ProjectSettingsDialog bridge={at.link} board={boardOf(of)} projects={all} onChanged={() => undefined} onClose={() => undefined} />);
  const saved = (at: ReturnType<typeof host>) => at.made("projectSpecsSet");

  it("says nothing of sharing for a project alone in its folder", async () => {
    const at = host([alpha, elsewhere]);
    const page = await settings(at, elsewhere, [alpha, elsewhere]);
    expect([folderNote(page), specsWarning(page)]).toEqual([null, null]);
  });

  it("names its peers under its folder, and the specs folder they share by the app's default", async () => {
    const all = [alpha, beta, elsewhere];
    const at = host(all);
    const page = await settings(at, beta, all);
    expect(words(page, ".dialog-header .shared-folder-note")).toBe(
      "Shared folder. Alpha (alpha) works in this folder too: files and Git are shared by design, and each project keeps its own board, team and history. The specs folder is shared as well: see Specs below.",
    );
    // Neither names a specs folder: both keep the app's.
    expect(specsWarning(page)).toContain("Alpha (alpha) also keeps its specs in .specs in this project folder");
    expect(specsWarning(page)).not.toContain("Beta (beta)");
    // Nothing is asked of the host until the person saves.
    expect(button(page, "Save specs").disabled).toBe(true);
    expect(saved(at)).toEqual([]);
  });

  it("takes a specs folder of its own when asked, and saves it for this project only", async () => {
    const all = [alpha, beta];
    const at = host(all);
    const page = await settings(at, beta, all);
    // Named after the project's slug; filled in, and left for the person to save.
    await press(page, "Use .specs-beta instead");
    expect(field(page, "specsFolder").value).toBe(".specs-beta");
    expect(specsWarning(page)).toBeNull();
    expect(saved(at)).toEqual([]);
    await press(page, "Save specs");
    expect(saved(at)).toEqual([{ project: "beta", call: { call: "projectSpecsSet", on: null, folder: ".specs-beta", variant: null } }]);
    expect(words(page, ".specs-save-row [role='status']")).toContain("Saved");
    // The folder itself is shared still; its specs folder no longer is.
    expect(words(page, ".dialog-header .shared-folder-note")).toBe(
      "Shared folder. Alpha (alpha) works in this folder too: files and Git are shared by design, and each project keeps its own board, team and history.",
    );
  });

  it("names the peer whose own specs folder this project's own is, and lets the sharing be saved", async () => {
    const mine = project("beta", { specs: { on: true, folder: ".specs-beta" } });
    const peer = project("alpha", { specs: { on: true, folder: "docs/specs" } });
    const at = host([peer, mine], appSpecs(false));
    const page = await settings(at, mine, [peer, mine]);
    expect(specsWarning(page)).toBeNull();
    set(field(page, "specsFolder"), "docs/specs/");
    expect(specsWarning(page)).toContain("Alpha (alpha) also keeps its specs in docs/specs");
    // Sharing on purpose is saved like any folder.
    await press(page, "Save specs");
    expect(saved(at)).toEqual([{ project: "beta", call: { call: "projectSpecsSet", on: true, folder: "docs/specs/", variant: null } }]);
    expect(page.querySelector("[role='alert']")).toBeNull();
  });

  it("offers a folder no other project in the folder has, when the first is taken", async () => {
    const taken = project("gamma", { specs: { on: false, folder: ".specs-beta" } });
    const at = host([alpha, beta, taken]);
    const page = await settings(at, beta, [alpha, beta, taken]);
    // Gamma's specs are off: it shares none now, and its folder is still not offered.
    expect(specsWarning(page)).toContain("Alpha (alpha) also keeps its specs in .specs");
    expect(specsWarning(page)).not.toContain("Gamma");
    expect(button(page, "Use .specs-beta-2 instead")).not.toBeNull();
  });
});

describe("removing a project that shares its folder", () => {
  const removing = (at: ReturnType<typeof host>, all: ProjectView[], onRemoved: (said: string) => void = () => undefined) =>
    mount(<RemoveProjectDialog bridge={at.link} project={alpha} projects={all} onRemoved={onRemoved} onClose={() => undefined} />);

  it("says nothing of peers for a project alone in its folder", async () => {
    const page = await removing(host([alpha, elsewhere]), [alpha, elsewhere]);
    expect(folderNote(page)).toBeNull();
  });

  it("names the peers it leaves alone, and removes this project by its slug", async () => {
    const all = [alpha, beta, elsewhere];
    const at = host(all);
    let said = "";
    const page = await removing(at, all, (text) => (said = text));
    expect(folderNote(page)).toBe(
      "Beta (beta) works in this folder too. Removing Alpha (alpha) ends only its own terminals and deletes only its own board rows. The folder and Beta (beta) are left untouched, and whatever it has running keeps running.",
    );
    await press(page, "Remove project");
    expect(at.made("projectRemove")).toEqual([{ project: "alpha", call: { call: "projectRemove" } }]);
    expect(said).toBe("Removed Alpha from ConsensFlow. Its folder on disk was not touched.");
  });

  it("names several peers", async () => {
    const all = [alpha, beta, project("gamma")];
    const page = await removing(host(all), all);
    expect(folderNote(page)).toContain("Beta (beta) and Gamma (gamma) work in this folder too.");
    expect(folderNote(page)).toContain("The folder and Beta (beta) and Gamma (gamma) are left untouched, and whatever they have running keeps running.");
  });
});

describe("two projects in one folder, in the window", () => {
  const item = (slug: string) => document.querySelector<HTMLElement>(`.project[data-slug="${slug}"]`);
  const select = (slug: string) => item(slug)?.querySelector<HTMLButtonElement>(".project-select") ?? null;
  const show = async (slug: string) => {
    await act(async () => select(slug)!.click());
    await act(async () => undefined);
  };
  const header = () => ({
    name: words(document, ".session-id h1"),
    shared: words(document, ".session-id .project-shared"),
    dir: words(document, ".session-id .project-directory"),
  });
  const workers = () => document.querySelector<HTMLElement>('.role-group[data-group="worker"]');
  const foldKeys = () => Object.keys(localStorage).filter((key) => key.startsWith("cf4.layout.board.groups.")).sort();
  const window = async (all: ProjectView[]) => {
    const at = host(all);
    await mount(<App link={at.link} />);
    return at;
  };

  it("tells them apart by their slugs, in the list and over the board", async () => {
    await window([alpha, beta, elsewhere]);
    for (const slug of ["alpha", "beta"]) {
      expect(words(item(slug)!, ".project-shared")).toBe(`${slug} · shared folder`);
      expect(select(slug)?.title).toBe(`${slug} · ${SHARED}`);
    }
    expect(item("alpha")?.querySelector(".project-tools button")?.getAttribute("aria-label")).toBe("Close Alpha (alpha)");
    expect(item("beta")?.querySelector(".project-tools button")?.getAttribute("aria-label")).toBe("Close Beta (beta)");
    // A project alone in its folder is drawn as it always was.
    expect(item("solo")?.querySelector(".project-shared")).toBeNull();
    expect(select("solo")?.title).toBe("/work/solo");
    expect(item("solo")?.querySelector(".project-tools button")?.getAttribute("aria-label")).toBe("Close Solo");
    // The first is shown: its name and folder as ever, and its slug since the folder is shared.
    expect(header()).toEqual({ name: "Alpha", shared: "alpha · shared folder", dir: SHARED });
    expect(document.querySelector(".session-id .project-shared")?.getAttribute("title")).toBe(
      "Shares this folder with Beta (beta): files and Git are shared, each board is its own",
    );
    await show("solo");
    expect(header()).toEqual({ name: "Solo", shared: null, dir: "/work/solo" });
  });

  it("tells apart two that go by one name", async () => {
    const first = project("shared");
    const second = project("shared-2", { name: "Shared" });
    await window([first, second]);
    expect([...document.querySelectorAll(".project .project-name")].map((one) => one.textContent)).toEqual(["Shared", "Shared"]);
    expect([...document.querySelectorAll(".project .project-shared")].map((one) => one.textContent)).toEqual([
      "shared · shared folder",
      "shared-2 · shared folder",
    ]);
    expect([...document.querySelectorAll(".project-tools button")].map((one) => one.getAttribute("aria-label"))).toEqual([
      "Close Shared (shared)",
      "Close Shared (shared-2)",
    ]);
    expect(header()).toEqual({ name: "Shared", shared: "shared · shared folder", dir: SHARED });
    await show("shared-2");
    expect(header()).toEqual({ name: "Shared", shared: "shared-2 · shared folder", dir: SHARED });
    // Its menu is named with its slug as well.
    act(() => {
      item("shared-2")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    expect(document.querySelector("[role='menu']")?.getAttribute("aria-label")).toBe("Shared (shared-2)");
  });

  it("shows each one's own board by its slug, though their members go by the same names", async () => {
    const at = await window([alpha, beta]);
    const shown = () => at.made("show").map(({ project: of }) => of);
    expect(shown()).toEqual(["alpha"]);
    expect(item("alpha")?.dataset.current).toBe("true");
    expect(document.querySelector('.chief-col .terminal-card[data-member="chief"]')).not.toBeNull();
    await show("beta");
    expect(shown().at(-1)).toBe("beta");
    expect([item("alpha")?.dataset.current, item("beta")?.dataset.current]).toEqual([undefined, "true"]);
    expect(header()).toEqual({ name: "Beta", shared: "beta · shared folder", dir: SHARED });
    expect(document.querySelector('.chief-col .terminal-card[data-member="chief"]')).not.toBeNull();
    expect(document.querySelector('tr[data-member="w1"]')).not.toBeNull();
  });

  it("does not light one project's terminal for another's member of the same name", async () => {
    await window([alpha, beta]);
    const chief = () => document.querySelector<HTMLElement>('.chief-col .terminal-card[data-member="chief"]')!;
    act(() => {
      chief().dispatchEvent(new FocusEvent("focusin", { bubbles: true }));
    });
    expect(chief().dataset.focused).toBe("true");
    await show("beta");
    // Beta's Chief was never gone to.
    expect(chief().dataset.focused).toBeUndefined();
  });

  it("keeps each one's folded groups under its own slug, never under the folder", async () => {
    await window([alpha, beta]);
    expect(workers()?.dataset.open).toBe("true");
    act(() => workers()!.querySelector<HTMLButtonElement>(".fold-group")!.click());
    expect(workers()?.dataset.open).toBe("false");
    expect(foldKeys()).toEqual(["cf4.layout.board.groups.alpha"]);
    // Beta's own, open still: Alpha's fold is not the folder's.
    await show("beta");
    expect(workers()?.dataset.open).toBe("true");
    await show("alpha");
    expect(workers()?.dataset.open).toBe("false");
    await show("beta");
    act(() => workers()!.querySelector<HTMLButtonElement>(".fold-group")!.click());
    act(() => workers()!.querySelector<HTMLButtonElement>(".fold-group")!.click());
    expect(foldKeys()).toEqual(["cf4.layout.board.groups.alpha", "cf4.layout.board.groups.beta"]);
    expect([localStorage.getItem("cf4.layout.board.groups.alpha"), localStorage.getItem("cf4.layout.board.groups.beta")]).toEqual(['["worker"]', "[]"]);
    // Nothing the window keeps is kept by a folder.
    for (const storage of [localStorage, sessionStorage]) {
      expect(Object.entries(storage).filter(([key, value]) => `${key}${String(value)}`.includes(SHARED))).toEqual([]);
    }
  });

  it("removes one and leaves the other as it was", async () => {
    const at = await window([alpha, beta]);
    await show("beta");
    act(() => workers()!.querySelector<HTMLButtonElement>(".fold-group")!.click());
    await show("alpha");
    act(() => {
      item("alpha")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    await act(async () => [...document.querySelectorAll<HTMLElement>("[role='menuitem']")].find((one) => one.textContent === "Remove project…")!.click());
    const dialog = document.querySelector<HTMLElement>("dialog")!;
    expect(folderNote(dialog)).toContain("Beta (beta) works in this folder too. Removing Alpha (alpha) ends only its own terminals");
    await press(dialog, "Remove project");
    await act(async () => undefined);
    // Alpha alone was asked of the host, and by its slug.
    expect(at.made("projectRemove")).toEqual([{ project: "alpha", call: { call: "projectRemove" } }]);
    expect(at.calls.filter(({ project: of, call }) => of === "beta" && call.call !== "show").map(({ call }) => call.call)).toEqual([]);
    // Beta is listed, shown, and alone in its folder now: drawn as a project alone is.
    expect([...document.querySelectorAll(".project")].map((one) => one.getAttribute("data-slug"))).toEqual(["beta"]);
    expect(item("beta")?.dataset.current).toBe("true");
    expect(item("beta")?.querySelector(".project-shared")).toBeNull();
    expect(select("beta")?.title).toBe(SHARED);
    expect(header()).toEqual({ name: "Beta", shared: null, dir: SHARED });
    expect(words(document, ".status-text")).toBe("Removed Alpha from ConsensFlow. Its folder on disk was not touched.");
    // Its board and its own fold are as they were.
    expect(document.querySelector('.chief-col .terminal-card[data-member="chief"]')).not.toBeNull();
    expect(workers()?.dataset.open).toBe("false");
    expect(localStorage.getItem("cf4.layout.board.groups.beta")).toBe('["worker"]');
  });
});
