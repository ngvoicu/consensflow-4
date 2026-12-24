// The projects on the left, in groups (`m-4335`): Active at work, Paused since the host started,
// Closed by the person, and Archived, folded under its count until asked for. A project's card says what can be done with
// it there, each act an icon named by its tip and to a screen reader.

import { type HTMLAttributes, type RefObject, useId } from "react";
import type { ProjectView } from "../bindings/ProjectView";
import { FoldButton, Icon, ICONS, IconButton, Problem } from "./parts";
import { PROJECT_ACTS, type ProjectAct } from "./projectActs";
import { groupProjects, isMenuKey, type ProjectGroups, projectSaid, projectsInFolder } from "./projectForms";

type Group = keyof ProjectGroups;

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
 * Says on a card's tools which side their tips open on (`tipSide`), for the cards of `list` in
 * `within`: one card, or the whole list. The tips themselves are the style sheet's, on hover and
 * keyboard focus.
 */
function placeTips(list: HTMLElement, within: Element | null = list) {
  if (!within) {
    return;
  }
  const edges = list.getBoundingClientRect();
  for (const tools of within.querySelectorAll<HTMLElement>(".project-tools")) {
    const button = tools.querySelector(".icon-button");
    const side = button ? tipSide(button.getBoundingClientRect(), edges) : "above";
    if (tools.dataset.tipSide !== side) tools.dataset.tipSide = side;
  }
}
/** The card an event in the list came from, if it came from one. */
const cardOf = (target: EventTarget) => (target as Element).closest(".project");

/**
 * The acts on a card, by its project's group. A paused project may still run routines, so it is
 * closed first, which ends what they started, and archived or deleted from there. An archived project is restored (to Closed) before
 * it is resumed, so it has no Resume; a host that archives nothing offers neither Archive nor Restore.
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

function ProjectCard({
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
}: {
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
}) {
  const acts = actsOf(group, canArchive);
  return (
    <li
      className="project"
      data-slug={one.slug}
      data-current={current ? "true" : undefined}
      onContextMenu={(event) => {
        event.preventDefault();
        onMenu(event.clientX, event.clientY);
      }}
    >
      <button
        type="button"
        className="project-select"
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
        <span className="project-name">{one.name}</span>
        {one.description ? <span className="project-description">{one.description}</span> : null}
        {shared ? <span className="project-shared">{one.slug} · shared folder</span> : null}
      </button>
      {group === "closed" || acts.length > 0 ? (
        <div className="project-tools">
          {/* Apart on the left, away from the acts that undo themselves: what it does cannot be undone. */}
          {group === "closed" ? (
            <IconButton className="project-action-delete" paths={ICONS.remove} tip="Delete" label={`Delete ${said}`} disabled={busy !== null} onClick={onRemove} />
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

export function ProjectsSidebar({
  projects,
  problem,
  shown,
  folded,
  listHidden,
  rail,
  pending,
  canArchive,
  tellsClosed,
  archivedOpen,
  onArchivedOpen,
  onFold,
  onSelect,
  onMenu,
  onAct,
  onRemove,
}: {
  /** As the host lists them; `null` until it has. */
  projects: readonly ProjectView[] | null;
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
  /** Whether the host tells a project the person closed from one that is only paused. */
  tellsClosed: boolean;
  archivedOpen: boolean;
  onArchivedOpen: (open: boolean) => void;
  onFold: () => void;
  onSelect: (slug: string) => void;
  onMenu: (slug: string, x: number, y: number) => void;
  onAct: (slug: string, act: ProjectAct) => void;
  onRemove: (slug: string) => void;
}) {
  const archivedListId = useId();
  const all = projects ?? [];
  const groups = groupProjects(all, tellsClosed);
  const cards = (group: Group) =>
    groups[group].map((one) => (
      <ProjectCard
        key={one.slug}
        one={one}
        group={group}
        said={projectSaid(all, one)}
        shared={projectsInFolder(all, one.dir, one.slug).length > 0}
        current={one.slug === shown}
        busy={pending.get(one.slug) ?? null}
        canArchive={canArchive}
        onSelect={() => onSelect(one.slug)}
        onMenu={(x, y) => onMenu(one.slug, x, y)}
        onAct={(act) => onAct(one.slug, act)}
        onRemove={() => onRemove(one.slug)}
      />
    ));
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
          groups[group].length > 0 ? (
            <section key={group} className="project-group" data-group={group}>
              <h3 className="project-group-name">{name}</h3>
              <ul className="project-group-list" aria-label={`${name} projects`}>
                {cards(group)}
              </ul>
            </section>
          ) : null,
        )}
        {groups.archived.length > 0 ? (
          <section className="project-group" data-group="archived">
            <h3 className="project-group-name">
              <button
                type="button"
                className="projects-archive-toggle"
                aria-expanded={archivedOpen}
                aria-controls={archivedListId}
                // Folded over the project shown: lit, so the list still says where the window is.
                data-current={!archivedOpen && groups.archived.some((one) => one.slug === shown) ? "true" : undefined}
                onClick={() => onArchivedOpen(!archivedOpen)}
              >
                <Icon paths={ICONS.fold} />
                Archived ({groups.archived.length})
              </button>
            </h3>
            {/* Folded, it holds no card: nothing in it is reached by the keyboard. */}
            <ul id={archivedListId} className="project-group-list" aria-label="Archived projects" hidden={!archivedOpen}>
              {archivedOpen ? cards("archived") : null}
            </ul>
          </section>
        ) : null}
        {projects?.length === 0 ? <p className="projects-empty">None yet. Start one with New project.</p> : null}
        {problem ? <Problem>{problem}</Problem> : null}
      </div>
    </nav>
  );
}
