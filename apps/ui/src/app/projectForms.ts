// What the project dialogs and the project's menu work out for themselves. The rules are
// the board's: a name that is refused is refused there, and said where it was typed.

import type { HarnessView } from "../bindings/HarnessView";
import type { MemberRole } from "../bindings/MemberRole";
import type { MemberSessionSpec } from "../bindings/MemberSessionSpec";
import type { MemberSpec } from "../bindings/MemberSpec";
import type { MemberView } from "../bindings/MemberView";
import type { ProjectView } from "../bindings/ProjectView";
import type { RouteView } from "../bindings/RouteView";
import type { Tier } from "../bindings/Tier";
import { effectiveRole, type SelectableMemberRole, slotCap, takesTasks } from "./roles";
import { harnessName } from "./words";

export { COUNSEL_CAP, isCoordinator, outlivesTasks, slotCap, takesTasks } from "./roles";

/**
 * The roles that take tasks from the Chief, in canonical display order: those a person can pick.
 * A member or a route the ledger still keeps as `advisor` is one of `architect`'s
 * (`effectiveRole`), shown under its name and never offered by its own.
 */
export type TakingRole = Exclude<SelectableMemberRole, "chief" | "counsel">;
/** Every role configured inside `SlotGrid` (all seven taking roles). */
export type SlotRole = TakingRole;

/** A role as it is said: one member in running words, its members as a heading, and what it does. */
interface RoleWords<R> {
  role: R;
  /** "worker", "architect / advisor": one member, in running words. */
  name: string;
  /** "Workers", "Architects / Advisors": its members, as a heading. Written out, never built from `name`. */
  group: string;
  does: string;
}
export const TAKING_ROLES: Array<RoleWords<TakingRole>> = [
  { role: "worker", name: "worker", group: "Workers", does: "edits project files, integrates work, and runs checks" },
  { role: "frontend", name: "frontend designer", group: "Frontend designers", does: "designs and builds UI layout, styles, and motion" },
  {
    role: "architect",
    name: "architect / advisor",
    group: "Architects / Advisors",
    does: "read-only by default. Writes design files only when asked. Worker and Frontend handle implementation",
  },
  { role: "reviewer", name: "reviewer", group: "Reviewers", does: "reviews finished work and reports numbered findings" },
  { role: "tester", name: "tester", group: "Testers", does: "runs checks and writes requested tests" },
  { role: "designer", name: "image designer", group: "Image designers", does: "generates and iterates on images and visual assets" },
  { role: "video", name: "video designer", group: "Video designers", does: "generates and iterates on videos and motion assets" },
];
export const SLOT_ROLES: Array<RoleWords<SlotRole>> = TAKING_ROLES;

const slotWordsOf = (role: MemberRole) => SLOT_ROLES.find((one) => one.role === effectiveRole(role));

/** A role's display label: "frontend designer", "image designer", "architect / advisor" (a legacy advisor's too), else its word. */
export function roleName(role: MemberRole): string {
  return slotWordsOf(role)?.name ?? role;
}

/** A role's members as a heading: "Workers", "Architects / Advisors", "Image designers". */
export function roleGroupName(role: MemberRole): string {
  return slotWordsOf(role)?.group ?? role;
}

/** The slot a member's role is configured in (`SlotGrid`); `null` for the Chief and a Counsel. */
export function slotRoleOf(role: MemberRole): SlotRole | null {
  return slotWordsOf(role)?.role ?? null;
}

/** Whether the ledger still keeps `advisor` for a member or a route, as its live word or beside the one it is shown by. */
const keptAsAdvisor = (one: { role: MemberRole; storedRole?: MemberRole }) => one.role === "advisor" || one.storedRole === "advisor";

/**
 * What a member was hired as, where the ledger still keeps `advisor` for it: read beside its
 * role, which is Architect / Advisor like any other's. Never a role to pick or to switch to.
 */
export function hiredAs(member: Pick<MemberView, "role" | "storedRole">): string | null {
  return keptAsAdvisor(member) ? "hired as advisor" : null;
}

/** What `hiredAs` means, for a tip. */
export const HIRED_AS_ADVISOR_TIP = "Hired as an Advisor before the Architect and Advisor roles became one. It works as an Architect / Advisor.";

/**
 * What a task was routed as, where the ledger still keeps `advisor` for its route: read beside
 * who has it, whatever that member was hired as. The route itself is Architect / Advisor.
 */
export function routedAs(route: Pick<RouteView, "role" | "storedRole"> | null): string | null {
  return route && keptAsAdvisor(route) ? "routed as advisor" : null;
}

/** What `routedAs` means, for a tip. */
export const ROUTED_AS_ADVISOR_TIP = "Routed to the Advisor role before the Architect and Advisor roles became one. It is an Architect / Advisor task.";

/** The four work tiers, highest first. */
export const TIERS: Tier[] = ["critical", "complex", "standard", "light"];

/** The first `<prefix>N` not taken, from 1. */
export const nextName = (prefix: string, taken: readonly string[]) => {
  let n = 1;
  while (taken.includes(`${prefix}${n}`)) {
    n += 1;
  }
  return `${prefix}${n}`;
};

/** The name a new Counsel is offered: `counsel`, or `counsel2`, `counsel3`… when that is taken. */
export function nextCounselName(taken: readonly string[]): string {
  return taken.includes("counsel") ? nextName("counsel", [...taken, "counsel1"]) : "counsel";
}

/**
 * How many instances one hire into a slot makes (`1×–5×`), and the most it may make: the slot's
 * cap less the members already in it. A slot of one makes one.
 */
export function hireCountFor(role: MemberRole, wanted: number | undefined, alreadyInSlot: number): { count: number; most: number } {
  const cap = slotCap(role);
  const most = cap <= 1 ? 1 : Math.max(1, cap - alreadyInSlot);
  return { count: Math.max(1, Math.min(most, Math.floor(wanted ?? 1))), most };
}

/** The most a project's name and description hold; the board refuses more. */
export const NAME_MOST = 100;
export const DESCRIPTION_MOST = 200;

/** The name a project gets when none is given: its folder's own. */
export function nameFromFolder(dir: string): string {
  const parts = dir.replace(/[\\/]+$/, "").split(/[\\/]/);
  return parts.at(-1) ?? "";
}

/** A folder as it is compared: `/` for `\`, and no slash at its end but a root's own (`/`, `C:/`). */
function comparedDir(dir: string): string {
  const bare = dir.trim().replace(/\\/g, "/").replace(/\/+$/, "");
  return bare === "" || /^[A-Za-z]:$/.test(bare) ? `${bare}/` : bare;
}

/**
 * Whether two project folders are written as the same place. By their letters only: the host
 * resolves links and the disk's own spelling, which a window cannot.
 */
export function sameProjectDir(a: string, b: string): boolean {
  return a.trim() !== "" && b.trim() !== "" && comparedDir(a) === comparedDir(b);
}

/** A parent project grouping one or more threads under one workspace (or one project the host names no workspace of). */
export interface ParentProject {
  /** Stable key across renders: `ws:<id>` when `workspace` is set, else `slug:<slug>`. */
  key: string;
  /** Persisted fold ID (`String(workspace.id)` when `workspace` is set, else `null`). */
  foldId: string | null;
  /** Parent project name (`workspace.name`, else the sole project's `name`). */
  name: string;
  /** Threads belonging to this parent, in the order the host lists them. */
  threads: ProjectView[];
}

/** Whether two projects are threads of the same parent project. */
export function sameParent(a: ProjectView, b: ProjectView): boolean {
  return a.workspace !== undefined && b.workspace !== undefined ? a.workspace.id === b.workspace.id : a.slug === b.slug;
}

/**
 * Groups projects into their parent projects by `workspace.id`, keeping the host's order of first
 * appearance and thread order inside each parent. A project without `workspace` is its own
 * single-thread parent.
 */
export function parentsOf(projects: readonly ProjectView[]): ParentProject[] {
  const byWorkspace = new Map<number, ParentProject>();
  const out: ParentProject[] = [];
  for (const one of projects) {
    if (one.workspace !== undefined) {
      const existing = byWorkspace.get(one.workspace.id);
      if (existing) {
        existing.threads.push(one);
      } else {
        const parent: ParentProject = {
          key: `ws:${one.workspace.id}`,
          foldId: String(one.workspace.id),
          name: one.workspace.name,
          threads: [one],
        };
        byWorkspace.set(one.workspace.id, parent);
        out.push(parent);
      }
    } else {
      out.push({
        key: `slug:${one.slug}`,
        foldId: null,
        name: one.name,
        threads: [one],
      });
    }
  }
  return out;
}

/** The thread's own label under its parent: `"Main"` when it still carries the parent's name. */
export function threadName(one: Pick<ProjectView, "name" | "workspace">): string {
  return one.workspace !== undefined && one.name === one.workspace.name ? "Main" : one.name;
}

/** A workspace rename can make two sibling names display as Main, including archived siblings. */
export function threadLabel(projects: readonly ProjectView[], one: ProjectView): string {
  const name = threadName(one);
  const duplicate = projects.some((other) => other.slug !== one.slug && sameParent(other, one) && threadName(other) === name);
  return duplicate ? `${name} (${one.slug})` : name;
}

/**
 * What the sidebar calls the thread that something in the thread `slug` came from. The host gives the
 * name it is kept under, which for Main is the project's. That name stays where no one other thread
 * has it, as for one removed or renamed since.
 */
export function originThreadLabel(projects: readonly ProjectView[], slug: string, originThread: string): string {
  const current = projects.find((one) => one.slug === slug);
  const [found, another] = current ? projects.filter((one) => one !== current && sameParent(one, current) && one.name === originThread) : [];
  return found && !another ? threadLabel(projects, found) : originThread;
}

/** The projects whose folder is `dir`, but for the one named `except`. */
export function projectsInFolder(projects: readonly ProjectView[], dir: string, except?: string): ProjectView[] {
  return projects.filter((one) => one.slug !== except && sameProjectDir(one.dir, dir));
}

/**
 * Projects belonging to *other* parent projects that work in `one`'s folder: sibling threads of the
 * same parent share a folder by design and are never counted here.
 */
export function parentPeersInFolder(projects: readonly ProjectView[], one: ProjectView): ProjectView[] {
  return projects.filter((other) => !sameParent(other, one) && sameProjectDir(other.dir, one.dir));
}

/** Both sections of a shared project use the first thread in host order as its identifier. */
export function parentLabel(projects: readonly ProjectView[], parent: ParentProject): string {
  const first = parent.threads[0];
  return first && parentPeersInFolder(projects, first).length ? `${parent.name} (${first.slug})` : parent.name;
}

/** Whether `one`'s parent project has multiple threads in `projects`. */
export function hasSiblingThreads(projects: readonly ProjectView[], one: ProjectView): boolean {
  return one.workspace !== undefined && projects.some((other) => other.slug !== one.slug && other.workspace?.id === one.workspace!.id);
}

/** What keeps a thread's memory and specs. A thread the host names no store of has its own. */
export function storeOf(one: ProjectView): number | string {
  return one.storeId ?? one.slug;
}

/**
 * Of the threads being removed, one for each store that goes with them: no thread left outside shares
 * it. `projects` is every thread, archived ones too, since they keep a store as well.
 */
export function storesLeaving(projects: readonly ProjectView[], targets: readonly ProjectView[]): ProjectView[] {
  const going = new Set(targets.map((one) => one.slug));
  const seen = new Set(projects.filter((one) => !going.has(one.slug)).map(storeOf));
  return targets.filter((one) => {
    const first = !seen.has(storeOf(one));
    seen.add(storeOf(one));
    return first;
  });
}

/** The project and thread shown together, including Main. */
export function projectTitle(one: ProjectView, projects: readonly ProjectView[] = []): string {
  return one.workspace ? `${one.workspace.name} / ${threadLabel(projects, one)}` : one.name;
}

/** Include a slug once for shared folders or ambiguous sibling names. */
export function projectSaid(projects: readonly ProjectView[], one: ProjectView): string {
  return parentPeersInFolder(projects, one).length > 0 ? `${projectTitle(one)} (${one.slug})` : projectTitle(one, projects);
}

/**
 * Parent projects named in running text: single-thread parents include their slug to tell apart
 * two separate projects of one name; multi-thread parents name the parent once with its thread count.
 */
export function parentsNamed(parents: readonly ParentProject[]): string {
  return listed(
    parents.map((parent) =>
      parent.threads.length === 1 && parent.threads[0]
        ? `${parent.name} (${parent.threads[0].slug})`
        : `${parent.name} (${parent.threads.length} threads)`,
    ),
  );
}

/**
 * The groups of the list on the left. Active: at work, neither closed nor archived. Paused: not
 * resumed since the host started, and its routines run meanwhile. Closed: by the person, to be
 * resumed. Archived: put away by the person, and restored to closed before it is resumed.
 */
export type ProjectGroup = "active" | "paused" | "closed" | "archived";

/**
 * The group a project is listed in. The host opens every project paused, and closes and archives
 * none.
 */
export function projectGroup(one: ProjectView): ProjectGroup {
  if (one.archived) return "archived";
  if (!one.paused) return "active";
  return one.closed ? "closed" : "paused";
}

/** Partitioned view of a parent project's threads (or a project list), preserving host order. */
export interface ParentThreadSelection {
  /** Non-archived threads (`active`, `paused`, `closed`) in host order. */
  open: ProjectView[];
  /** Archived threads in host order. */
  archived: ProjectView[];
  /** Active or paused threads in host order (targets of parent `"close"` / `"Close all"`). */
  closable: ProjectView[];
  /** First liveliest non-archived thread (`active` > `paused` > `closed`), or `null` when none is open. */
  liveliestOpen: ProjectView | null;
  /** Group of `liveliestOpen` (`active` > `paused` > `closed`), or `"archived"` when none is open. */
  openGroup: ProjectGroup;
}

/**
 * Selects and partitions threads in host order (optionally scoped to one `workspaceId`):
 * `open` (non-archived), `archived`, `closable` (`active` or `paused`), `liveliestOpen`
 * (first `active`, else first `paused`, else first `closed`), and `openGroup`.
 */
export function selectParentThreads(
  threads: readonly ProjectView[],
  options?: { workspaceId?: number },
): ParentThreadSelection {
  const workspaceId = options?.workspaceId;
  const open: ProjectView[] = [];
  const archived: ProjectView[] = [];
  const closable: ProjectView[] = [];
  let firstActive: ProjectView | null = null;
  let firstPaused: ProjectView | null = null;
  let firstClosed: ProjectView | null = null;
  for (const one of threads) {
    if (workspaceId !== undefined && one.workspace?.id !== workspaceId) {
      continue;
    }
    const group = projectGroup(one);
    if (group === "archived") {
      archived.push(one);
    } else {
      open.push(one);
      if (group === "active") {
        closable.push(one);
        firstActive ??= one;
      } else if (group === "paused") {
        closable.push(one);
        firstPaused ??= one;
      } else {
        firstClosed ??= one;
      }
    }
  }
  const liveliestOpen = firstActive ?? firstPaused ?? firstClosed;
  const openGroup: ProjectGroup = firstActive
    ? "active"
    : firstPaused
      ? "paused"
      : firstClosed
        ? "closed"
        : "archived";
  return { open, archived, closable, liveliestOpen, openGroup };
}

/**
 * The group a parent project's card sits in: its liveliest non-archived thread's group
 * (Active > Paused > Closed), or `"archived"` when every thread passed is archived.
 */
export function groupOfParent(threads: readonly ProjectView[]): ProjectGroup {
  return selectParentThreads(threads).openGroup;
}

/**
 * The project to show once `slug` (and any `alsoArchived` slugs) is archived: prefer a sibling
 * thread of the same parent (active, then paused, then closed), else the first still active,
 * paused, or closed project overall. With every other project archived too it stays on `slug`,
 * which says how to restore it.
 */
export function nextProjectAfterArchive(projects: readonly ProjectView[], slug: string, alsoArchived: readonly string[] = []): string {
  const excluded = new Set([slug, ...alsoArchived]);
  const target = projects.find((one) => one.slug === slug);
  const rest = projects.filter((one) => !excluded.has(one.slug));
  if (target?.workspace !== undefined) {
    const sibling = selectParentThreads(rest, { workspaceId: target.workspace.id }).liveliestOpen;
    if (sibling) return sibling.slug;
  }
  return selectParentThreads(rest).liveliestOpen?.slug ?? slug;
}

/** "Alpha (alpha)", "Alpha (alpha) and Beta (beta)": projects by name, told apart by their slugs. */
export function projectsNamed(projects: readonly ProjectView[]): string {
  return listed(projects.map((one) => `${one.name} (${one.slug})`));
}

/** Names as a sentence lists them: `A`, `A and B`, `A, B and C`. */
export function listed(names: readonly string[]): string {
  return names.length < 2 ? names.join("") : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`;
}

/** The room a menu keeps between itself and the window's edge. */
const EDGE = 8;

/** Where a menu of `size` asked for at `at` is put, to be whole inside a window of `room`. */
export function placedWithin(at: number, size: number, room: number): number {
  return Math.max(EDGE, Math.min(at, room - size - EDGE));
}

/** A member's fields as a dialog holds them. */
export interface MemberDraft {
  name: string;
  harness: string;
  /** The model as its harness lists it (what `--model` takes, Pi's `provider/id`); empty: none picked. */
  model: string;
  /** An effort its model lists; empty: the harness's own. */
  effort: string;
  /** The read of the harness's models the model was picked from, for the host to check it against. */
  read: string | null;
  /**
   * The person's own arguments a member was given before models were picked from lists: kept
   * as they are, shown, and cleared on asking. A new member has none; none are typed.
   */
  args: string[];
  /** Role and tier for `SlotGrid` members (taking roles). */
  role: SlotRole;
  tier: Tier | "";
  /** Optional existing CLI session ID to continue in place on New Project (Chief/Counsel) or Hire Counsel. */
  sessionId?: string;
}

export const emptyDraft = (name: string): MemberDraft => ({ name, harness: "", model: "", effort: "", read: null, args: [], role: "worker", tier: "" });

export function draftOf(member: MemberView): MemberDraft {
  // A Switch that waits on its own harness is the pick made last: what it runs on now, sent again, would take it back.
  const waiting = member.pendingSwitch?.harness === member.harness ? member.pendingSwitch : null;
  return {
    name: member.name,
    harness: member.harness,
    model: (waiting ? waiting.model : (member.modelName ?? member.model)) ?? "",
    effort: (waiting ?? member).effort ?? "",
    read: null,
    args: member.args,
    role: slotRoleOf(member.role) ?? "worker",
    tier: member.tier ?? "",
  };
}

/** Builds a wire `MemberSpec` from a form draft. */
export function specOf(draft: MemberDraft, kind: "chief" | "counsel" | "taking"): MemberSpec {
  const role: MemberRole = kind === "taking" ? draft.role : kind;
  return {
    name: draft.name.trim(),
    role,
    harness: draft.harness,
    model: draft.model === "" ? null : draft.model,
    effort: draft.model === "" || draft.effort === "" ? null : draft.effort,
    read: draft.read,
    args: draft.args,
    tier: takesTasks(role) && draft.tier !== "" ? draft.tier : null,
  };
}

/** Maximum Session ID length enforced by `cf_harness::external_session::validate_external_session_id`. */
export const SESSION_ID_MAX = 200;

/** Concise guidance shown with the optional Session ID input. */
export const SESSION_ID_HINT =
  "Leave blank to start a new session, or enter an existing session ID for this project folder to continue in place. Keeps harness context; pre-CF4 history is not automatically published to the board.";

const UUID_HARNESSES = new Set(["claude", "codex", "agy", "muse"]);
const HYPHENATED_UUID = /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;
const CONTROL_CHAR = /[\x00-\x1f\x7f]/;
const ASCII_PRINTABLE = /^[\x20-\x7e]+$/;
const PI_SESSION_ID = /^[A-Za-z0-9](?:[A-Za-z0-9_.-]*[A-Za-z0-9])?$/;
const DEVIN_SESSION_ID = /^[A-Za-z0-9][A-Za-z0-9_-]*$/;

/** Whether a session begun outside ConsensFlow can be continued. One of Grok Build's never runs ConsensFlow's hooks, so the host refuses it. */
export function continuesOutsideSessions(harness: string): boolean {
  return harness !== "grok";
}

/** Format placeholder for a harness's optional Session ID field. */
export function sessionIdPlaceholder(harness: string): string {
  if (harness === "") {
    return "Choose a harness first";
  }
  if (UUID_HARNESSES.has(harness)) {
    return "Existing session UUID";
  }
  if (harness === "pi") {
    return "Existing Pi session ID";
  }
  if (harness === "devin") {
    return "Existing Devin session ID";
  }
  return "Existing session ID";
}

/** Trims outer whitespace from an optional Session ID; returns `undefined` when blank. */
export function trimmedSessionId(raw: string | undefined): string | undefined {
  const trimmed = raw?.trim() ?? "";
  return trimmed === "" ? undefined : trimmed;
}

/**
 * Client-side syntax guard mirroring `cf_harness::external_session::validate_external_session_id`.
 * Blank values are valid (start a fresh session). Existence, project-folder ownership, and claims
 * are validated by the host so real host errors are never hidden.
 */
export function sessionIdProblem(harness: string, raw: string | undefined): string | null {
  const id = trimmedSessionId(raw);
  if (id === undefined) {
    return null;
  }
  if (harness === "") {
    return "Choose a harness before entering a session ID.";
  }
  if (CONTROL_CHAR.test(id)) {
    return "Session ID cannot contain control characters.";
  }
  if (id.length > SESSION_ID_MAX || !ASCII_PRINTABLE.test(id)) {
    return `Session ID must be 1 to ${SESSION_ID_MAX} ASCII characters.`;
  }
  if (UUID_HARNESSES.has(harness)) {
    return HYPHENATED_UUID.test(id)
      ? null
      : "Enter a full hyphenated UUID (for example, 019bca11-1234-7abc-8000-0123456789ab).";
  }
  if (harness === "pi") {
    if (id.toLowerCase().endsWith(".jsonl")) {
      return "Enter the Pi session ID, not the .jsonl filename.";
    }
    if (id.includes("/") || id.includes("\\") || id.includes("..")) {
      return "Enter the Pi session ID, not a file path.";
    }
    return PI_SESSION_ID.test(id)
      ? null
      : "Pi session IDs use letters, digits, '.', '_' or '-', starting and ending with a letter or digit.";
  }
  if (harness === "devin") {
    return DEVIN_SESSION_ID.test(id)
      ? null
      : "Devin session IDs start with a letter or digit and use only letters, digits, '_' or '-'.";
  }
  return null;
}

/** Builds the optional `ProjectStart.sessions` array from standing-seat drafts, omitting blanks. */
export function sessionSpecsOf(drafts: readonly Pick<MemberDraft, "name" | "sessionId">[]): MemberSessionSpec[] {
  const out: MemberSessionSpec[] = [];
  for (const draft of drafts) {
    const member = draft.name.trim();
    const sessionId = trimmedSessionId(draft.sessionId);
    if (member && sessionId) {
      out.push({ member, sessionId });
    }
  }
  return out;
}

/** Default handle prefix for each `SlotGrid` role. */
export const NAME_PREFIX: Record<SlotRole, string> = {
  worker: "w",
  frontend: "fe",
  architect: "ar",
  reviewer: "r",
  tester: "t",
  designer: "d",
  video: "v",
};

const MEMBER_NAME_MAX = 32;

/** Capitalizes the first character of a sentence fragment. */
export const capitalize = (text: string): string =>
  text === "" ? "" : `${text[0]!.toUpperCase()}${text.slice(1)}`;

/** Single-line runtime summary: `"Pi · openai/luna · low"`, with optional default-model, args, and pending-switch notes. */
export function formatRunsOn(
  target: {
    harness: string;
    model?: string | null;
    modelName?: string | null;
    effort?: string | null;
    args?: readonly string[];
    pendingSwitch?: { to: string; waitingOn?: string | null } | null;
    switchingTo?: string | null;
  },
  options?: {
    harnesses?: readonly HarnessView[] | undefined;
    showDefaultModel?: boolean;
  },
): string {
  const model = target.modelName ?? target.model ?? "";
  const pendingTo = target.pendingSwitch?.to || target.switchingTo;
  const waitingOn = target.pendingSwitch?.waitingOn;
  return [
    harnessName(target.harness, options?.harnesses),
    model || (options?.showDefaultModel ? "default model" : ""),
    target.effort ?? "",
    target.args && target.args.length > 0 ? `args: ${target.args.join(" ")}` : "",
    pendingTo ? `switching to ${pendingTo} after turn${waitingOn ? ` (${waitingOn})` : ""}` : "",
  ]
    .filter(Boolean)
    .join(" · ");
}

export function roleWords(member: Pick<MemberView, "role" | "tier">): string {
  const role = roleName(member.role);
  return member.tier ? `${member.tier} ${role}` : role;
}

/**
 * The project to show when the list of projects changes: the one shown, while it is in the
 * list, archived or not; the one just started, until the list has heard of it; otherwise, when
 * `preferredWorkspaceId` is given, a remaining non-archived sibling thread of that parent
 * (active, paused, then closed); otherwise the first as the list on the left has them: active,
 * paused, closed, then archived. `null` keeps what is shown.
 */
export function projectToShow(
  projects: readonly ProjectView[] | null,
  shown: string | null,
  justStarted: string | null,
  preferredWorkspaceId?: number | null,
): string | null {
  if (!projects || projects.length === 0 || (shown !== null && projects.some((one) => one.slug === shown))) {
    return null;
  }
  if (shown !== null && shown === justStarted) {
    return null;
  }
  if (preferredWorkspaceId !== undefined && preferredWorkspaceId !== null) {
    const sibling = selectParentThreads(projects, { workspaceId: preferredWorkspaceId }).liveliestOpen;
    if (sibling) return sibling.slug;
  }
  const all = selectParentThreads(projects);
  return (all.liveliestOpen ?? all.archived[0])?.slug ?? null;
}

/** Maximum parallel instances allowed inside one multi-instance slot. */
export const SLOT_INSTANCES_MOST = 5;

/**
 * Generates `count` unique valid plain member handles (`<= 32` chars) starting from `baseName`,
 * avoiding all names in `taken`. Numbered handles like `w1` advance naturally (`w1, w2, w3`);
 * word/model handles like `gpt-6-2-astra` append `-2, -3, ...`.
 */
export function expandInstanceNames(baseName: string, count: number, taken: readonly string[]): string[] {
  const cleanBase = baseName.trim() || "m";
  const wanted = Math.max(1, Math.min(SLOT_INSTANCES_MOST, Math.floor(count)));
  const used = new Set(taken);
  if (wanted === 1 && !used.has(cleanBase)) {
    return [cleanBase];
  }
  const out: string[] = [];
  const numbered = /^([a-z][a-z0-9-]*?[a-z-])(\d+)$/.exec(cleanBase) ?? /^([a-z]+)(\d+)$/.exec(cleanBase);
  if (numbered) {
    const prefix = numbered[1] ?? "w";
    let n = Math.max(1, Number.parseInt(numbered[2] ?? "1", 10));
    while (out.length < wanted && n < 10_000) {
      const num = String(n);
      const stem = prefix.slice(0, Math.max(1, MEMBER_NAME_MAX - num.length));
      const candidate = `${stem}${num}`;
      n += 1;
      if (!used.has(candidate)) {
        used.add(candidate);
        out.push(candidate);
      }
    }
    return out;
  }
  const stem = cleanBase.slice(0, MEMBER_NAME_MAX).replace(/-+$/g, "") || "m";
  if (!used.has(stem)) {
    used.add(stem);
    out.push(stem);
  }
  let n = 2;
  while (out.length < wanted && n < 10_000) {
    const suffix = `-${n}`;
    const candidate = `${stem.slice(0, Math.max(1, MEMBER_NAME_MAX - suffix.length)).replace(/-+$/g, "") || "m"}${suffix}`;
    n += 1;
    if (!used.has(candidate)) {
      used.add(candidate);
      out.push(candidate);
    }
  }
  return out;
}

/** Whether the menu key was pressed: the context-menu key, or Shift+F10 where there is none. */
export function isMenuKey(event: { key: string; shiftKey: boolean }): boolean {
  return event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey);
}

/** The item a menu's arrow keys go to from `at` among `count`; `null` for any other key. */
export function menuItemAfter(key: string, at: number, count: number): number | null {
  const last = count - 1;
  switch (key) {
    case "ArrowDown":
      return at >= last ? 0 : at + 1;
    case "ArrowUp":
      return at <= 0 ? last : at - 1;
    case "Home":
      return 0;
    case "End":
      return last;
    default:
      return null;
  }
}
