// What the project dialogs and the project's menu work out for themselves. The rules are
// the board's: a name that is refused is refused there, and said where it was typed.

import type { HarnessView } from "../bindings/HarnessView";
import type { MemberRole } from "../bindings/MemberRole";
import type { MemberSpec } from "../bindings/MemberSpec";
import type { MemberView } from "../bindings/MemberView";
import type { ProjectView } from "../bindings/ProjectView";
import type { RouteView } from "../bindings/RouteView";
import type { Tier } from "../bindings/Tier";
import { effectiveRole, hasTier, type SelectableMemberRole, slotCap } from "./roles";

export { allowsBackup, COUNSEL_CAP, hasTier, holdsWork, isCoordinator, outlivesTasks, slotCap, takesTasks } from "./roles";

/**
 * The roles that take tasks from the Chief or a lead, in canonical display order: those a person
 * can pick. A member or a route the ledger still keeps as `advisor` is one of `architect`'s
 * (`effectiveRole`), shown under its name and never offered by its own.
 */
export type TakingRole = Exclude<SelectableMemberRole, "chief" | "lead" | "counsel">;
/** Every role configured inside `SlotGrid` (tier-less Leads first, then taking roles). */
export type SlotRole = "lead" | TakingRole;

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
    does: "researches, analyzes, and advises, read-only by default; on design work, may write design documents, schemas, contracts, and module skeletons",
  },
  { role: "reviewer", name: "reviewer", group: "Reviewers", does: "reviews finished work and reports numbered findings" },
  { role: "tester", name: "tester", group: "Testers", does: "runs checks and writes requested tests" },
  { role: "designer", name: "image designer", group: "Image designers", does: "generates images with Codex or Antigravity (no tier; max 1)" },
];
export const SLOT_ROLES: Array<RoleWords<SlotRole>> = [
  { role: "lead", name: "lead", group: "Leads", does: "owns features end-to-end and delegates subtasks (no tier; up to 5)" },
  ...TAKING_ROLES,
];

/** The image designer's harness when the host names none that can draw. */
export const DEFAULT_DESIGNER_HARNESS = "codex";

/** Every harness the host says can generate images, in the host's order. */
export function imageHarnesses<H extends Pick<HarnessView, "id" | "canGenerateImages">>(harnesses?: ReadonlyArray<H> | null): H[] {
  return (harnesses ?? []).filter((h) => h.canGenerateImages);
}

/**
 * The harness a new image designer starts on, among those the host says can draw: Codex when
 * it is on this computer, else the first that is; failing those, Codex when it can draw, else
 * the first that can; else Codex. A harness the host does not say is installed is not counted
 * as on this computer.
 */
export function designerHarness(
  harnesses?: ReadonlyArray<Pick<HarnessView, "id" | "canGenerateImages"> & { installed?: boolean }> | null,
): string {
  const able = imageHarnesses(harnesses);
  const here = able.filter((h) => h.installed === true);
  return (
    (here.find((h) => h.id === DEFAULT_DESIGNER_HARNESS) ?? here[0] ?? able.find((h) => h.id === DEFAULT_DESIGNER_HARNESS) ?? able[0])?.id ??
    DEFAULT_DESIGNER_HARNESS
  );
}

const slotWordsOf = (role: MemberRole) => SLOT_ROLES.find((one) => one.role === effectiveRole(role));

/** A role's display label: "frontend designer", "image designer", "architect / advisor" (a legacy advisor's too), else its word. */
export function roleName(role: MemberRole): string {
  return slotWordsOf(role)?.name ?? role;
}

/** A role's members as a heading: "Leads", "Workers", "Architects / Advisors". */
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

/** The projects whose folder is `dir`, but for the one named `except`. */
export function projectsInFolder(projects: readonly ProjectView[], dir: string, except?: string): ProjectView[] {
  return projects.filter((one) => one.slug !== except && sameProjectDir(one.dir, dir));
}

/** A project as it is said where one is acted on: by its name, and its slug too where it shares its folder. */
export function projectSaid(projects: readonly ProjectView[], one: ProjectView): string {
  return projectsInFolder(projects, one.dir, one.slug).length > 0 ? `${one.name} (${one.slug})` : one.name;
}

/** The list on the left in its three groups, each in the order the host lists its projects. */
export interface ProjectGroups {
  /** At work: neither closed nor archived. */
  active: ProjectView[];
  /** Closed, to be resumed. */
  closed: ProjectView[];
  /** Put away by the person: restored to closed before it is resumed. */
  archived: ProjectView[];
}

/** The group a project is listed in. Archived is told apart from closed: the host opens every project closed, and archives none. */
export function projectGroup(one: ProjectView): keyof ProjectGroups {
  return one.archived ? "archived" : one.paused ? "closed" : "active";
}

export function groupProjects(projects: readonly ProjectView[]): ProjectGroups {
  const groups: ProjectGroups = { active: [], closed: [], archived: [] };
  for (const one of projects) {
    groups[projectGroup(one)].push(one);
  }
  return groups;
}

/**
 * The project to show once `slug` is archived: the first still active, else the first closed.
 * With every other project archived too it stays on `slug`, which says how to restore it. `slug`
 * is left out by name: the list may not have heard of its archiving yet.
 */
export function nextProjectAfterArchive(projects: readonly ProjectView[], slug: string): string {
  const { active, closed } = groupProjects(projects.filter((one) => one.slug !== slug));
  return (active[0] ?? closed[0])?.slug ?? slug;
}

/** "Alpha (alpha)", "Alpha (alpha) and Beta (beta)": projects by name, told apart by their slugs. */
export function projectsNamed(projects: readonly ProjectView[]): string {
  const said = projects.map((one) => `${one.name} (${one.slug})`);
  return said.length <= 2 ? said.join(" and ") : `${said.slice(0, -1).join(", ")} and ${said.at(-1)}`;
}

/** The specs folder a project has when it names none and the app names none. */
export const DEFAULT_SPECS_FOLDER = ".specs";

/** A specs folder as it is compared: `raw`, else `fallback`, with `./.specs/` and `.specs` one folder. */
export function normalizeSpecsFolder(raw: string | null | undefined, fallback: string): string {
  const written = raw?.trim() || fallback.trim() || DEFAULT_SPECS_FOLDER;
  const cleaned = written
    .replace(/\\/g, "/")
    .replace(/\/{2,}/g, "/")
    .replace(/^(\.\/)+/, "")
    .replace(/\/+$/, "");
  return cleaned || DEFAULT_SPECS_FOLDER;
}

/** The specs folder `project` has, whether or not its specs are on. */
const specsFolderOf = (project: ProjectView, appFolder: string) => normalizeSpecsFolder(project.specs?.folder, appFolder);

/**
 * Those of `sameFolderPeers` whose specs are on in the very folder this project's are: their
 * boards and this one read and write the same specs. None while this project's specs are off.
 */
export function peersSharingSpecsFolder(
  sameFolderPeers: readonly ProjectView[],
  effectiveOn: boolean,
  effectiveFolder: string,
  appOn: boolean,
  appFolder: string,
): ProjectView[] {
  if (!effectiveOn) {
    return [];
  }
  const folder = normalizeSpecsFolder(effectiveFolder, appFolder);
  return sameFolderPeers.filter((peer) => (peer.specs?.on ?? appOn) && specsFolderOf(peer, appFolder) === folder);
}

/**
 * A specs folder of this project's own, `.specs-<hint>`, that none of `sameFolderPeers` has, on
 * or off: taking it ends one sharing without starting another.
 */
export function distinctSpecsFolder(hint: string, sameFolderPeers: readonly ProjectView[], appFolder: string): string {
  const taken = new Set(sameFolderPeers.map((peer) => specsFolderOf(peer, appFolder)));
  const stem = `${DEFAULT_SPECS_FOLDER}-${sanitizeMemberHandle(hint) || "project"}`;
  let folder = stem;
  for (let n = 2; taken.has(folder); n += 1) {
    folder = `${stem}-${n}`;
  }
  return folder;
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
  /** Role and optional tier for `SlotGrid` members (Leads and taking roles). */
  role: SlotRole;
  tier: Tier | "";
}

export function draftOf(member: MemberView): MemberDraft {
  return {
    name: member.name,
    harness: member.harness,
    model: member.modelName ?? member.model ?? "",
    effort: member.effort ?? "",
    read: null,
    args: member.args,
    role: slotRoleOf(member.role) ?? "worker",
    tier: member.tier ?? "",
  };
}

/**
 * Builds a wire `MemberSpec` from a form draft. An image designer with no harness picked yet
 * (sent before its form settled on one) goes on `designerFallback`: the host's own pick from
 * `designerHarness`, where the dialog has it.
 */
export function specOf(draft: MemberDraft, kind: "chief" | "lead" | "counsel" | "taking", designerFallback: string = DEFAULT_DESIGNER_HARNESS): MemberSpec {
  const role: MemberRole = kind === "taking" ? draft.role : kind;
  const designer = role === "designer";
  return {
    name: draft.name.trim(),
    role,
    harness: designer ? draft.harness || designerFallback : draft.harness,
    model: designer || draft.model === "" ? null : draft.model,
    effort: designer || draft.model === "" || draft.effort === "" ? null : draft.effort,
    read: designer ? null : draft.read,
    args: draft.args,
    tier: hasTier(role) && draft.tier !== "" ? draft.tier : null,
    backupOf: null,
  };
}

/** Default handle prefix for each `SlotGrid` role. */
export const NAME_PREFIX: Record<SlotRole, string> = {
  lead: "lead",
  worker: "w",
  frontend: "fe",
  architect: "ar",
  reviewer: "r",
  tester: "t",
  designer: "d",
};

const MEMBER_NAME_MAX = 32;
const MODEL_NAME_PREFIXES = [
  "gpt-",
  "claude-",
  "gemini-",
  "codex-",
  "agy-",
  "pi-",
  "devin-",
  "muse-",
  "opus-",
  "sonnet-",
  "haiku-",
  "o1-",
  "o3-",
  "o4-",
  "deepseek-",
  "qwen-",
  "llama-",
  "mistral-",
  "grok-",
];

/** Normalizes arbitrary harness/model words into a valid plain member handle (`[a-z0-9-]`, <= 32). */
export function sanitizeMemberHandle(raw: string, maxLen = MEMBER_NAME_MAX): string {
  const cleaned = raw
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return cleaned.slice(0, maxLen).replace(/-+$/g, "");
}

function baseModelHandle(harness: string, model: string, effort: string): string {
  const trimmedModel = model.trim();
  const tailModel = trimmedModel.includes("/") ? (trimmedModel.split("/").at(-1) ?? trimmedModel) : trimmedModel;
  const modelSlug = sanitizeMemberHandle(tailModel);
  const effortSlug = sanitizeMemberHandle(effort);
  if (modelSlug) {
    if (effortSlug && !modelSlug.endsWith(`-${effortSlug}`)) {
      return sanitizeMemberHandle(`${modelSlug}-${effortSlug}`);
    }
    return modelSlug;
  }
  const harnessSlug = sanitizeMemberHandle(harness);
  return harnessSlug ? sanitizeMemberHandle(`${harnessSlug}-default`) : "";
}

/**
 * Whether `currentName` looks auto-derived from a harness/model (e.g. CF3-imported handles like
 * `gpt-6-1-terra-max`, `codex-gpt-6-2-astra-xhigh`, or `claude-opus-5-5-high`) rather than a
 * short seat/custom name (`w1`, `r1`, `alice`, `chief`, `lead1`, `counsel`).
 */
export function looksModelDerivedName(currentName: string, oldHarness: string, oldModel: string, oldEffort: string): boolean {
  const normalized = currentName.trim().toLowerCase().replace(/-backup$/, "").replace(/-\d+$/, "");
  if (!normalized) {
    return false;
  }
  const oldBase = baseModelHandle(oldHarness, oldModel, oldEffort);
  const oldWithoutEffort = baseModelHandle(oldHarness, oldModel, "");
  const oldHarnessSlug = sanitizeMemberHandle(oldHarness);
  if (
    (oldBase && normalized === oldBase) ||
    (oldWithoutEffort && normalized === oldWithoutEffort) ||
    (oldHarnessSlug && oldBase && normalized === sanitizeMemberHandle(`${oldHarnessSlug}-${oldBase}`)) ||
    (oldHarnessSlug && normalized === sanitizeMemberHandle(`${oldHarnessSlug}-default`))
  ) {
    return true;
  }
  return MODEL_NAME_PREFIXES.some((prefix) => normalized.startsWith(prefix));
}

/**
 * Builds a unique, valid handle derived from `(harness, model, effort)` (adding `-backup` for
 * backups and `-2`, `-3`, ... when already taken by another member in the project).
 */
export function suggestedModelName(
  harness: string,
  model: string,
  effort: string,
  taken: readonly string[],
  options?: { backup?: boolean },
): string {
  const suffix = options?.backup ? "-backup" : "";
  const rawBase = baseModelHandle(harness, model, effort);
  if (!rawBase) {
    return "";
  }
  const takenSet = new Set(taken.map((name) => name.toLowerCase()));
  const baseCap = MEMBER_NAME_MAX - suffix.length;
  const stem = rawBase.slice(0, baseCap).replace(/-+$/g, "") || "m";
  const first = `${stem}${suffix}`;
  if (first !== "person" && first !== "board" && !takenSet.has(first)) {
    return first;
  }
  for (let n = 2; n < 1000; n += 1) {
    const num = `-${n}`;
    const candidate = `${stem.slice(0, baseCap - num.length).replace(/-+$/g, "") || "m"}${num}${suffix}`;
    if (!takenSet.has(candidate)) {
      return candidate;
    }
  }
  return first;
}

/**
 * "standard reviewer": a member's role, with its tier when it takes tasks;
 * "backup of w1 (standard worker)" for a backup.
 */
export function roleWords(member: { role: MemberRole; tier: Tier | null; backupOf?: string | null }): string {
  const said = roleName(member.role);
  const words = member.tier ? `${member.tier} ${said}` : said;
  return member.backupOf ? `backup of ${member.backupOf} (${words})` : words;
}

/**
 * The project to show when the list of projects changes: the one shown, while it is in the
 * list, archived or not; the one just started, until the list has heard of it; otherwise the
 * first as the list on the left has them, an active one before a closed one before an archived
 * one. `null` keeps what is shown.
 */
export function projectToShow(projects: readonly ProjectView[] | null, shown: string | null, justStarted: string | null): string | null {
  if (!projects || projects.length === 0 || (shown !== null && projects.some((one) => one.slug === shown))) {
    return null;
  }
  if (shown !== null && shown === justStarted) {
    return null;
  }
  const { active, closed, archived } = groupProjects(projects);
  return (active[0] ?? closed[0] ?? archived[0])?.slug ?? null;
}

/** Maximum parallel primary instances allowed inside one multi-instance slot. */
export const SLOT_INSTANCES_MOST = 5;

/**
 * Generates `count` unique valid plain member handles (`<= 32` chars) starting from `baseName`,
 * avoiding all names in `taken`. Numbered handles like `w1` advance naturally (`w1, w2, w3`);
 * word/model handles like `gpt-6-2-astra` append `-2, -3, ...`.
 */
export function expandInstanceNames(baseName: string, count: number, taken: readonly string[]): string[] {
  const cleanBase = baseName.trim() || "m";
  const wanted = Math.max(1, Math.min(SLOT_INSTANCES_MOST, Math.floor(count)));
  if (wanted === 1) {
    return [cleanBase];
  }
  const used = new Set(taken);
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
