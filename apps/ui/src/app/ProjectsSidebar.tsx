// Group projects by activity, splitting archived threads into the Archived section.
// Hosts without project-threads keep the flat list.

import { type HTMLAttributes, type ReactNode, type RefObject, useId } from "react";
import type { BoardView } from "../bindings/BoardView";
import type { ProjectView } from "../bindings/ProjectView";
import { FoldButton, Icon, ICONS, IconButton, Problem } from "./parts";
import { PROJECT_ACTS, type ProjectAct } from "./projectActs";
import {
  groupOfParent,
  groupProjects,
  isMenuKey,
  parentLabel,
  parentPeersInFolder,
  type ParentProject,
  parentsOf,
  projectGroup,
  type ProjectGroups,
  projectSaid,
  selectParentThreads,
  threadLabel,
  threadName,
} from "./projectForms";

type Group = keyof ProjectGroups;
type ThreadDotState = "waiting" | "active" | "paused" | "closed" | "archived";
export type ParentButton = "toggle" | "select" | "add";

function parentButton(target: EventTarget): ParentButton {
  const button = (target as Element).closest("button");
  if (button?.classList.contains("project-parent-toggle")) return "toggle";
  if (button?.classList.contains("project-parent-add")) return "add";
  return "select";
}

/** The groups that are always open, in their order. */
const OPEN_GROUPS = [
  ["active", "Active"],
  ["paused", "Paused"],
  ["closed", "Closed"],
] as const;

/** The room a tip takes beyond its button: its own height, the gap between them, and a little air. */
const TIP_ROOM = 32;

/**
 * The side of its button a tip opens on, so that the list's edge never cuts it: over the button,
 * as long as the list shows that much above it, and under it where the list's top is too near.
 * In a list too short for either, the side with more room.
 */
export function tipSide(button: { top: number; bottom: number }, list: { top: number; bottom: number }): "above" | "below" {
  const above = button.top - list.top;
  return above >= TIP_ROOM || above >= list.bottom - button.bottom ? "above" : "below";
}

/**
 * Says on a card's tools (and parent head `+`) which side their tips open on (`tipSide`), for the
 * items of `list` in `within`: one item, or the whole list. The tips themselves are the style
 * sheet's, on hover and keyboard focus.
 */
function placeTips(list: HTMLElement, within: Element | null = list) {
  if (!within) {
    return;
  }
  const edges = list.getBoundingClientRect();
  const containers = within.matches(".project-tools, .project-parent-head")
    ? [within as HTMLElement]
    : [...within.querySelectorAll<HTMLElement>(".project-tools, .project-parent-head")];
  for (const tools of containers) {
    const button = tools.querySelector(".icon-button");
    const side = button ? tipSide(button.getBoundingClientRect(), edges) : "above";
    if (tools.dataset.tipSide !== side) tools.dataset.tipSide = side;
  }
}

/** The card or parent head an event in the list came from, if it came from one. */
const cardOf = (target: EventTarget) => (target as Element).closest(".project, .project-parent-head");

/**
 * The acts on a card or thread row, by its project's group. A paused project may still run
 * routines, so it is closed first, which ends what they started, and archived or deleted from
 * there. An archived project is restored (to Closed) before it is resumed, so it has no Resume; a
 * host that archives nothing offers neither Archive nor Restore.
 */
function actsOf(group: Group, canArchive: boolean): ProjectAct[] {
  switch (group) {
    case "active":
      return ["close"];
    case "paused":
      return ["close", "resume"];
    case "closed":
      return canArchive ? ["archive", "resume"] : ["resume"];
    case "archived":
      return canArchive ? ["restore"] : [];
  }
}

/** Unread inbox count for a project, reading live from `board` when that project's board is loaded. */
function liveInboxCount(one: ProjectView, board: BoardView | null, tellsClosed: boolean): number {
  const live = board !== null && board.project.slug === one.slug ? board : null;
  const view = live ? live.project : one;
  const group = projectGroup(view, tellsClosed);
  if (group !== "active" && group !== "paused") {
    return 0;
  }
  return live ? live.unreadForYou + (live.pendingApprovals ?? []).length : (one.inboxForYou ?? 0);
}

/** Status dot with screen-reader text so colour is never the sole indicator. */
function StatusDot({ state, count = 0 }: { state: ThreadDotState; count?: number }) {
  const text = state === "waiting" ? `${count} waiting for you` : state;
  return (
    <span className="project-thread-dot" data-state={state}>
      <span className="visually-hidden">{text}</span>
    </span>
  );
}

interface RowProps {
  one: ProjectView;
  group: Group;
  /** Its name where it is acted on: with its slug where it shares its folder. */
  said: string;
  shared: boolean;
  current: boolean;
  /** The act under way on its project, if any, asked for here or over its board: none of its acts can be pressed meanwhile. */
  busy: ProjectAct | null;
  canArchive: boolean;
  onSelect: () => void;
  onMenu: (x: number, y: number) => void;
  onAct: (act: ProjectAct) => void;
  onRemove: () => void;
}

/** Both legacy cards and thread rows use the same keyboard, selection and action controls. */
function ProjectRow({
  one,
  group,
  said,
  shared,
  current,
  busy,
  canArchive,
  onSelect,
  onMenu,
  onAct,
  onRemove,
  state,
  children,
}: RowProps & { state?: ThreadDotState; children?: ReactNode }) {
  const acts = actsOf(group, canArchive);
  return (
    <li
      className={state ? "project project-thread" : "project"}
      data-state={state}
      data-slug={one.slug}
      data-current={current ? "true" : undefined}
      onContextMenu={(event) => {
        event.preventDefault();
        onMenu(event.clientX, event.clientY);
      }}
    >
      <button
        type="button"
        className={state ? "project-select project-thread-select" : "project-select"}
        title={shared ? `${one.slug} · ${one.dir}` : one.dir}
        aria-current={current ? "true" : undefined}
        aria-haspopup="menu"
        onClick={onSelect}
        onKeyDown={(event) => {
          if (isMenuKey(event)) {
            event.preventDefault();
            const box = event.currentTarget.getBoundingClientRect();
            onMenu(box.left, box.bottom);
          }
        }}
      >
        {children ?? (
          <>
            <span className="project-name">{one.name}</span>
            {one.description ? <span className="project-description">{one.description}</span> : null}
            {shared ? <span className="project-shared">{one.slug} · shared folder</span> : null}
          </>
        )}
      </button>
      {group === "closed" || acts.length > 0 ? (
        <div className={state ? "project-tools project-thread-tools" : "project-tools"} data-busy={busy !== null ? "true" : undefined}>
          {group === "closed" ? (
            <IconButton
              className="project-action-delete"
              paths={ICONS.remove}
              tip="Delete"
              label={`Delete ${said}`}
              disabled={busy !== null}
              onClick={onRemove}
            />
          ) : null}
          {acts.map((act) => (
            <IconButton
              key={act}
              paths={ICONS[act]}
              tip={busy === act ? PROJECT_ACTS[act].doing : PROJECT_ACTS[act].name}
              label={`${PROJECT_ACTS[act].name} ${said}`}
              busy={busy === act}
              disabled={busy !== null}
              onClick={() => onAct(act)}
            />
          ))}
        </div>
      ) : null}
    </li>
  );
}

function ThreadRow({ all, inboxCount, ...row }: RowProps & { all: readonly ProjectView[]; inboxCount: number }) {
  const { one, group } = row;
  const state = inboxCount > 0 ? "waiting" : group;
  const source = one.forkedFrom ? all.find((candidate) => candidate.slug === one.forkedFrom) : undefined;
  const label = threadLabel(all, one);
  const duplicate = label !== threadName(one);
  const subline = one.description || (one.forkedFrom ? `Forked from ${source ? threadLabel(all, source) : one.forkedFrom}` : null);
  return (
    <ProjectRow {...row} state={state}>
      <span className="project-thread-line">
        <StatusDot state={state} count={inboxCount} />
        {one.workspace ? <span className="visually-hidden">{one.workspace.name} / </span> : null}
        <span className="project-thread-name" data-duplicate={duplicate || undefined}>{label}</span>
        {row.shared && !duplicate ? <span className="visually-hidden"> ({one.slug})</span> : null}
        {inboxCount > 0 ? <span className="project-thread-count" aria-hidden="true">{inboxCount}</span> : null}
      </span>
      {subline ? <span className="project-thread-sub" title={subline}>{subline}</span> : null}
    </ProjectRow>
  );
}

function ParentCard({
  parent,
  visibleThreads,
  preferredThread,
  section,
  all,
  board,
  shown,
  folded,
  pending,
  canArchive,
  tellsClosed,
  onToggleFold,
  onSelect,
  onThreadMenu,
  onParentMenu,
  onAct,
  onRemove,
  onNewThread,
}: {
  parent: ParentProject;
  /** Threads shown in this section (either non-archived or archived). */
  visibleThreads: readonly ProjectView[];
  preferredThread: (threads: readonly ProjectView[]) => ProjectView | undefined;
  section: "open" | "archived";
  all: readonly ProjectView[];
  board: BoardView | null;
  shown: string | null;
  folded: boolean;
  pending: ReadonlyMap<string, ProjectAct>;
  canArchive: boolean;
  tellsClosed: boolean;
  onToggleFold: () => void;
  onSelect: (slug: string) => void;
  onThreadMenu: (slug: string, x: number, y: number) => void;
  onParentMenu: (x: number, y: number, button: ParentButton) => void;
  onAct: (slug: string, act: ProjectAct) => void;
  onRemove: (slug: string) => void;
  onNewThread: (sourceSlug: string) => void;
}) {
  const listId = useId();
  const selectThread = (open: (slug: string) => void) => {
    const target = preferredThread(visibleThreads);
    if (target) open(target.slug);
  };
  const unreadTotal =
    section === "open"
      ? visibleThreads.reduce((sum, one) => sum + liveInboxCount(one, board, tellsClosed), 0)
      : 0;
  const foldedOverCurrent = folded && visibleThreads.some((one) => one.slug === shown);
  const headDotState: ThreadDotState =
    unreadTotal > 0 ? "waiting" : groupOfParent(visibleThreads, tellsClosed);
  const first = parent.threads[0];
  const name = parentLabel(all, parent);
  const parentShared = name !== parent.name;
  const parentDir = first?.dir ?? "";

  return (
    <li
      className="project-parent"
      data-parent={parent.key}
      data-folded={folded ? "true" : undefined}
      data-current={foldedOverCurrent ? "true" : undefined}
    >
      <div
        className="project-parent-head"
        onContextMenu={(event) => {
          event.preventDefault();
          onParentMenu(event.clientX, event.clientY, parentButton(event.target));
        }}
        onKeyDown={(event) => {
          if (isMenuKey(event)) {
            event.preventDefault();
            const button = event.target as HTMLElement;
            const box = button.getBoundingClientRect();
            onParentMenu(box.left, box.bottom, parentButton(button));
          }
        }}
      >
        <button
          type="button"
          className="project-parent-toggle"
          aria-label={`${folded ? "Expand" : "Collapse"} ${name} threads`}
          aria-expanded={!folded}
          aria-controls={listId}
          aria-haspopup="menu"
          onClick={onToggleFold}
        >
          <Icon paths={ICONS.fold} />
        </button>
        <button
          type="button"
          className="project-parent-select"
          aria-haspopup="menu"
          aria-current={foldedOverCurrent ? "true" : undefined}
          title={parentShared ? `${name} · shared folder · ${parentDir}` : parentDir}
          onClick={() => selectThread(onSelect)}
        >
          {folded ? <StatusDot state={headDotState} count={unreadTotal} /> : null}
          <span className="project-parent-title">
            <span className="project-parent-name">{parent.name}</span>
            {parentShared ? (
              <span className="project-shared">{first?.slug}<span className="visually-hidden"> · shared folder</span></span>
            ) : null}
          </span>
        </button>
        {unreadTotal > 0 ? (
          <span className="project-parent-badge" title={`${unreadTotal} waiting for you`}>
            <span aria-hidden="true">{unreadTotal}</span>
            {!folded ? <span className="visually-hidden">{unreadTotal} waiting for you</span> : null}
          </span>
        ) : null}
        {section === "open" ? (
          <IconButton
            className="project-parent-add"
            paths={ICONS.plus}
            tip="New thread"
            label={`New thread in ${name}`}
            onClick={() => selectThread(onNewThread)}
          />
        ) : null}
      </div>
      {/* Folded, it holds no rows: the keyboard never reaches hidden threads. */}
      <ul id={listId} className="project-threads" aria-label={`${name} threads`} hidden={folded}>
        {!folded
          ? visibleThreads.map((one) => {
              const rowGroup = projectGroup(one, tellsClosed);
              const inboxCount = liveInboxCount(one, board, tellsClosed);
              return (
                <ThreadRow
                  key={one.slug}
                  one={one}
                  all={all}
                  group={rowGroup}
                  said={projectSaid(all, one)}
                  shared={parentShared}
                  current={one.slug === shown}
                  busy={pending.get(one.slug) ?? null}
                  inboxCount={inboxCount}
                  canArchive={canArchive}
                  onSelect={() => onSelect(one.slug)}
                  onMenu={(x, y) => onThreadMenu(one.slug, x, y)}
                  onAct={(act) => onAct(one.slug, act)}
                  onRemove={() => onRemove(one.slug)}
                />
              );
            })
          : null}
      </ul>
    </li>
  );
}

type SidebarEntry =
  | { kind: "legacy"; project: ProjectView }
  | { kind: "parent"; parent: ParentProject; threads: ProjectView[]; section: "open" | "archived" };

export function ProjectsSidebar({
  projects,
  board = null,
  problem,
  shown,
  folded,
  listHidden,
  rail,
  pending,
  canArchive,
  canThreads = false,
  tellsClosed,
  archivedOpen,
  foldedParents = new Set(),
  preferredThread,
  onArchivedOpen,
  onToggleParentFold,
  onFold,
  onSelect,
  onMenu,
  onParentMenu,
  onAct,
  onRemove,
  onNewThread,
}: {
  /** As the host lists them; `null` until it has. */
  projects: readonly ProjectView[] | null;
  /** Currently loaded board, so live unread counts stay in sync with InboxBanner. */
  board?: BoardView | null;
  problem: string | null;
  /** The project the window shows. */
  shown: string | null;
  folded: boolean;
  /** Folded to its rail, and not floating beside it. */
  listHidden: boolean;
  /** The rail's peek (`useRailPeek`): the rail and the list that floats from it are this one element's. */
  rail: { ref: RefObject<HTMLElement | null> } & Pick<HTMLAttributes<HTMLElement>, "onPointerMove" | "onPointerLeave">;
  /** The act under way on each project that has one (`useProjectActs`). */
  pending: ReadonlyMap<string, ProjectAct>;
  /** Whether the host archives projects (`project-archive`). */
  canArchive: boolean;
  /** Whether the host advertises `"project-threads"` (older hosts render a flat list). */
  canThreads?: boolean;
  /** Whether the host tells a project the person closed from one that is only paused. */
  tellsClosed: boolean;
  archivedOpen: boolean;
  /** Folded parent IDs (`workspace.id` as string) persisted per `latched.hostId`. */
  foldedParents?: ReadonlySet<string>;
  preferredThread: (threads: readonly ProjectView[]) => ProjectView | undefined;
  onArchivedOpen: (open: boolean) => void;
  onToggleParentFold?: (foldId: string) => void;
  onFold: () => void;
  onSelect: (slug: string) => void;
  onMenu: (slug: string, x: number, y: number) => void;
  onParentMenu?: (parent: ParentProject, section: "open" | "archived", x: number, y: number, button: ParentButton) => void;
  onAct: (slug: string, act: ProjectAct) => void;
  onRemove: (slug: string) => void;
  onNewThread?: (sourceSlug: string, parentKey: string) => void;
}) {
  const archivedListId = useId();
  const all = projects ?? [];

  const buckets: Record<Group, SidebarEntry[]> = { active: [], paused: [], closed: [], archived: [] };
  if (!canThreads) {
    const flat = groupProjects(all, tellsClosed);
    for (const g of ["active", "paused", "closed", "archived"] as const) {
      for (const one of flat[g]) {
        buckets[g].push({ kind: "legacy", project: one });
      }
    }
  } else {
    for (const parent of parentsOf(all)) {
      const { open, archived, openGroup } = selectParentThreads(parent.threads, { tellsClosed });
      if (open.length > 0) {
        buckets[openGroup].push({ kind: "parent", parent, threads: open, section: "open" });
      }
      if (archived.length > 0) {
        buckets.archived.push({ kind: "parent", parent, threads: archived, section: "archived" });
      }
    }
  }

  const archivedThreadCount = all.filter((one) => one.archived).length;

  const renderEntries = (group: Group) =>
    buckets[group].map((entry) => {
      if (entry.kind === "legacy") {
        const one = entry.project;
        return (
          <ProjectRow
            key={one.slug}
            one={one}
            group={group}
            said={projectSaid(all, one)}
            shared={parentPeersInFolder(all, one).length > 0}
            current={one.slug === shown}
            busy={pending.get(one.slug) ?? null}
            canArchive={canArchive}
            onSelect={() => onSelect(one.slug)}
            onMenu={(x, y) => onMenu(one.slug, x, y)}
            onAct={(act) => onAct(one.slug, act)}
            onRemove={() => onRemove(one.slug)}
          />
        );
      }
      const { parent, threads, section } = entry;
      const isFolded = parent.foldId !== null && foldedParents.has(parent.foldId);
      return (
        <ParentCard
          key={`${parent.key}:${section}`}
          parent={parent}
          visibleThreads={threads}
          preferredThread={preferredThread}
          section={section}
          all={all}
          board={board}
          shown={shown}
          folded={isFolded}
          pending={pending}
          canArchive={canArchive}
          tellsClosed={tellsClosed}
          onToggleFold={() => parent.foldId !== null && onToggleParentFold?.(parent.foldId)}
          onSelect={onSelect}
          onThreadMenu={onMenu}
          onParentMenu={(x, y, button) => onParentMenu?.(parent, section, x, y, button)}
          onAct={onAct}
          onRemove={onRemove}
          onNewThread={(sourceSlug) => onNewThread?.(sourceSlug, parent.key)}
        />
      );
    });

  return (
    <nav className="sidebar" aria-label="Projects" {...rail}>
      <div className="panel-head">
        <h2 className="sidebar-title">Projects</h2>
        <FoldButton pressed={!folded} what="Projects" to="left" onClick={onFold} />
      </div>
      {folded ? (
        <button type="button" className="col-rail-label" onClick={onFold} title="Expand Projects">
          Projects
        </button>
      ) : null}
      {/* The list scrolls, and would cut a tip at its edge: each is placed as its card is come to, and as the list moves. */}
      <div
        className="projects"
        hidden={listHidden}
        onPointerOver={(event) => placeTips(event.currentTarget, cardOf(event.target))}
        onFocus={(event) => placeTips(event.currentTarget, cardOf(event.target))}
        onScroll={(event) => placeTips(event.currentTarget)}
      >
        {OPEN_GROUPS.map(([group, name]) =>
          buckets[group].length > 0 ? (
            <section key={group} className="project-group" data-group={group}>
              <h3 className="project-group-name">{name}</h3>
              <ul className="project-group-list" aria-label={`${name} projects`}>
                {renderEntries(group)}
              </ul>
            </section>
          ) : null,
        )}
        {archivedThreadCount > 0 ? (
          <section className="project-group" data-group="archived">
            <h3 className="project-group-name">
              <button
                type="button"
                className="projects-archive-toggle"
                aria-expanded={archivedOpen}
                aria-controls={archivedListId}
                // Folded over the project shown: lit, so the list still says where the window is.
                data-current={!archivedOpen && all.some((one) => one.archived && one.slug === shown) ? "true" : undefined}
                onClick={() => onArchivedOpen(!archivedOpen)}
              >
                <Icon paths={ICONS.fold} />
                Archived ({archivedThreadCount})
              </button>
            </h3>
            {/* Folded, it holds no card: nothing in it is reached by the keyboard. */}
            <ul id={archivedListId} className="project-group-list" aria-label="Archived projects" hidden={!archivedOpen}>
              {archivedOpen ? renderEntries("archived") : null}
            </ul>
          </section>
        ) : null}
        {projects?.length === 0 ? <p className="projects-empty">None yet. Start one with New project.</p> : null}
        {problem ? <Problem>{problem}</Problem> : null}
      </div>
    </nav>
  );
}
