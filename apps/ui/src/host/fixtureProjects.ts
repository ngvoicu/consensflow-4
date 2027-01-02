// The made-up projects, as the list on the left has them, and the acts that move, start and rename them.

import type { BoardCall } from "../bindings/BoardCall";
import type { HostResponse } from "../bindings/HostResponse";
import type { ProjectView } from "../bindings/ProjectView";
import { FIXTURE_BOARD, refused } from "./fixtureBoard";
import type { FixtureRules } from "./fixtureRules";

export const NO_PROJECT = refused("no such project");

/**
 * The made-up projects, as the list on the left groups them: the board's own, a fork of it and one
 * more at work, one only paused, one closed, one archived. Close, Resume, Archive and Restore in the
 * preview move them between the groups as the host does, and change nothing else.
 */
const PROJECTS: ProjectView[] = [
  FIXTURE_BOARD.project,
  { slug: "pantry-reminders", name: "reminders", dir: "/Users/demo/projects/pantry", description: null, paused: false, workspace: { id: 1, name: "pantry" }, storeId: 1, forkedFrom: "pantry" },
  { slug: "ledger", name: "ledger", dir: "/Users/demo/projects/ledger", description: null, paused: false, workspace: { id: 2, name: "ledger" }, storeId: 2 },
  { slug: "cellar", name: "cellar", dir: "/Users/demo/projects/cellar", description: "what is kept downstairs", paused: true, closed: true, workspace: { id: 3, name: "cellar" }, storeId: 3 },
  { slug: "orchard", name: "orchard", dir: "/Users/demo/projects/orchard", description: null, paused: true, workspace: { id: 4, name: "orchard" }, storeId: 4 },
  { slug: "attic", name: "attic", dir: "/Users/demo/projects/attic", description: null, paused: true, closed: true, archived: true, workspace: { id: 5, name: "attic" }, storeId: 5 },
];

export const FIXTURE_SLUGS = PROJECTS.map((one) => one.slug);

/** Whose terminals Close ends and Resume starts: the whole made-up team's. */
const EVERYONE = FIXTURE_BOARD.members.map((member) => member.name);

type ProjectCall = Extract<
  BoardCall,
  { call: "projectClose" | "projectResume" | "projectThreadStart" | "projectRename" | "projectArchive" | "projectRestore" }
>;

export class FixtureProjects {
  private projects = PROJECTS.map((one) => ({ ...one }));

  constructor(
    /** Says that a project's board changed, as the host does: the list and its board are asked for again. */
    private readonly changed: (slug: string) => void,
    /** Where the rules of a thread started here are kept. */
    private readonly rules: FixtureRules,
  ) {}

  /** A list of its own each time, as the host's is: the window tells a new list by that. */
  list(): ProjectView[] {
    return [...this.projects];
  }

  find(slug: string | null): ProjectView | undefined {
    return this.projects.find((one) => one.slug === slug);
  }

  /** What is asked of the project `slug`, refused as the host refuses it. */
  answer(call: ProjectCall, slug: string | null): HostResponse {
    const was = this.find(slug);
    if (!was) return NO_PROJECT;
    switch (call.call) {
      case "projectClose":
        // An archived project is closed already, and stays archived.
        return {
          kind: "board",
          reply: { reply: "projectClosed", project: this.become(was, was.archived ? "archived" : "closed"), ended: EVERYONE, all_ended: true },
        };
      case "projectResume":
        return was.archived
          ? refused(`${was.name} is archived; restore it first before resuming (cf4 project restore)`)
          : { kind: "board", reply: { reply: "projectResumed", project: this.become(was, "active"), started: EVERYONE, not_started: [] } };
      case "projectArchive":
        return was.paused
          ? { kind: "board", reply: { reply: "projectArchived", project: this.become(was, "archived") } }
          : refused(`${was.name} is active; close it first before archiving (cf4 project close)`);
      case "projectRestore":
        // Restore only takes a project out of Archived: one in use stays in use.
        return { kind: "board", reply: { reply: "projectRestored", project: this.become(was, was.paused ? "closed" : "active") } };
      case "projectThreadStart":
        return this.startThread(was, call);
      case "projectRename":
        return this.rename(was, call);
    }
  }

  /** Moves a made-up project to another group of the list. */
  private become(was: ProjectView, group: "active" | "closed" | "archived"): ProjectView {
    const { archived: _, closed: __, ...rest } = was;
    const now: ProjectView = { ...rest, paused: group !== "active", ...(group === "active" ? {} : { closed: true }), ...(group === "archived" ? { archived: true } : {}) };
    this.projects = this.projects.map((one) => (one === was ? now : one));
    this.changed(now.slug);
    return now;
  }

  /** Starts another thread of the project `from` is one of, as the host does: beside it, and at work. */
  private startThread(from: ProjectView, call: Extract<BoardCall, { call: "projectThreadStart" }>): HostResponse {
    if (from.archived) {
      return refused(`${from.name} is archived; restore it first before starting a thread from it (cf4 project restore)`);
    }
    if (call.fork && call.rules) {
      return refused("a fork has the rules of the thread it is made from: change them once it is there");
    }
    const slug = this.freeSlug(`${from.workspace?.name ?? from.name} ${call.name}`);
    this.rules.begin(slug, call.rules ?? this.rules.of(from.slug));
    const project: ProjectView = {
      slug,
      name: call.name,
      dir: from.dir,
      description: call.description || null,
      paused: false,
      ...(from.workspace ? { workspace: from.workspace } : {}),
      ...(from.storeId === undefined ? {} : { storeId: from.storeId }),
      ...(call.fork ? { forkedFrom: from.slug } : {}),
    };
    return this.started(project);
  }

  /** Starts a project of its own in a folder, with its Main thread at work. */
  start(call: Extract<BoardCall, { call: "projectStart" }>): HostResponse {
    const name = call.name ?? call.dir.split("/").filter(Boolean).at(-1) ?? "project";
    const slug = this.freeSlug(name);
    this.rules.begin(slug, call.rules);
    const id = 1 + Math.max(...this.projects.map((one) => one.workspace?.id ?? 0));
    return this.started({ slug, name, dir: call.dir, description: null, paused: false, workspace: { id, name }, storeId: id });
  }

  private freeSlug(name: string): string {
    const wanted = name.toLowerCase().replace(/[^a-z0-9]+/g, "-");
    let slug = wanted;
    for (let again = 2; this.projects.some((one) => one.slug === slug); again += 1) slug = `${wanted}-${again}`;
    return slug;
  }

  private started(project: ProjectView): HostResponse {
    this.projects.push(project);
    this.changed(project.slug);
    return { kind: "board", reply: { reply: "projectStarted", project, chief_failed: null, not_started: [] } };
  }

  /** Only a project rename changes the workspace and threads that still carry its name. */
  private rename(named: ProjectView, call: Extract<BoardCall, { call: "projectRename" }>): HostResponse {
    const workspace = call.workspace ? named.workspace : undefined;
    const was = workspace?.name ?? named.name;
    const renamed = this.projects.filter((one) => (workspace ? one.workspace?.id === workspace.id : one === named));
    const now = renamed.map((one) => ({
      ...one,
      name: !call.workspace || one.name === was ? call.name : one.name,
      ...(workspace ? { workspace: { ...workspace, name: call.name } } : {}),
    }));
    this.projects = this.projects.map((one) => now[renamed.indexOf(one)] ?? one);
    for (const one of now) this.changed(one.slug);
    return { kind: "board", reply: { reply: "projectRenamed", project: now[renamed.indexOf(named)] ?? named, was } };
  }
}
