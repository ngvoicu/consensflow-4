import { useEffect, useRef, useState } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import { useLatest } from "../hooks";
import { nextProjectAfterArchive, projectToShow, selectParentThreads } from "../projectForms";
import type { Overlays } from "./useOverlays";

export type ShownProject = ReturnType<typeof useShownProject>;

/** A parent can appear in both sections. Opening its archive keeps the last open thread. */
const visitKey = (one: ProjectView) => `${one.workspace?.id}:${one.archived ? "archived" : "open"}`;

/**
 * The project the window shows and the task open on it: chosen by the person, or for them when
 * the one shown is removed or archived. `unfoldFor` opens the parent of the thread gone to.
 */
export function useShownProject({
  projects,
  sessionScope,
  overlays,
  unfoldFor,
}: {
  projects: readonly ProjectView[] | null;
  sessionScope: string;
  overlays: Overlays;
  unfoldFor: (one: ProjectView | undefined) => void;
}) {
  const [scope, setScope] = useState(sessionScope);
  const [project, setProject] = useState<string | null>(null);
  const [openTask, setOpenTask] = useState<string | null>(null);
  // As they are when an answer comes back: another project may have been chosen while it was waited for.
  const shownNow = useLatest(project);
  const projectsNow = useLatest(projects);
  /** Started from this window, and not in the list yet. */
  const justStarted = useRef<string | null>(null);
  // Last known workspace ID of the shown project on the current host scope, so removing the shown
  // thread prefers a remaining sibling thread before falling back to another project.
  const lastShown = useRef<{ scope: string; slug: string | null; workspaceId: number | null }>({ scope: sessionScope, slug: null, workspaceId: null });

  /** Shows a project, or none, with no task open. */
  const goTo = (slug: string | null) => {
    setProject(slug);
    setOpenTask(null);
  };

  // Never start a board watch on the new host with a selection from the previous host.
  if (scope !== sessionScope) {
    setScope(sessionScope);
    goTo(null);
  }

  useEffect(() => {
    if (lastShown.current.scope !== sessionScope) {
      justStarted.current = null;
      lastShown.current = { scope: sessionScope, slug: null, workspaceId: null };
    }
    const listed = projects !== null && project !== null && projects.some((one) => one.slug === project);
    if (listed && justStarted.current === project) {
      justStarted.current = null;
    }
    // The shown project is gone from the list (removed elsewhere), unless it was only just
    // started and the list has yet to name it.
    const gone = projects !== null && project !== null && !listed && project !== justStarted.current ? project : null;
    if (gone !== null) {
      setOpenTask(null);
      overlays.gone(gone);
    }
    if (projects !== null) {
      overlays.listed(projects, justStarted.current);
    }
    const last = lastShown.current;
    const preferredWorkspaceId = gone !== null && last.scope === sessionScope && last.slug === gone ? last.workspaceId : null;
    const next = projectToShow(projects, project, justStarted.current, preferredWorkspaceId);
    if (next !== null) {
      setProject(next);
    } else if (gone !== null) {
      // It was the last one: no project is shown.
      setProject(null);
    }
    // What `overlays` does is only to set its state.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projects, project, sessionScope]);

  const lastVisit = useRef(new Map<string, string>());
  // Auto-unfold a folded parent when navigating to a thread inside it (never on initial load or
  // direct host switch, so persisted folds survive reload, reconnect, and switching hosts).
  const navigated = useRef<{ scope: string; slug: string | null }>({ scope: sessionScope, slug: null });
  useEffect(() => {
    const was = navigated.current;
    if (was.scope !== sessionScope) lastVisit.current.clear();
    const target = was.scope === sessionScope ? projects?.find((one) => one.slug === project) : undefined;
    navigated.current = { scope: sessionScope, slug: target?.slug ?? null };
    if (!target) {
      return;
    }
    if (target.workspace) lastVisit.current.set(visitKey(target), target.slug);
    lastShown.current = { scope: sessionScope, slug: target.slug, workspaceId: target.workspace?.id ?? null };
    if (was.slug !== null && was.slug !== target.slug) {
      unfoldFor(target);
    }
  }, [project, projects, sessionScope, unfoldFor]);

  return {
    project,
    openTask,
    setOpenTask,
    goTo,
    /** Called on a press of the project name or a request to copy a thread. */
    preferredThread: (threads: readonly ProjectView[]) => {
      const first = threads[0];
      const last = first && lastVisit.current.get(visitKey(first));
      return threads.find((one) => one.slug === last) ?? selectParentThreads(threads).liveliestOpen ?? first;
    },
    /** Shows a project just started here: it stays shown until the list names it. */
    started: (slug: string) => {
      justStarted.current = slug;
      goTo(slug);
    },
    /** The projects `slugs` are archived: from the one shown, the window goes to the next still in use. */
    archived: (slugs: readonly string[]) => {
      const shown = shownNow.current;
      if (shown === null || !slugs.includes(shown)) {
        return;
      }
      goTo(nextProjectAfterArchive(projectsNow.current ?? [], shown, slugs));
      overlays.archived(slugs);
    },
    /** The projects `slugs` are removed: from the one shown, the window goes to a thread beside it, or to another project. */
    removed: (slugs: readonly string[], targets: readonly ProjectView[]) => {
      const shown = shownNow.current;
      if (shown === null || !slugs.includes(shown)) {
        return;
      }
      const list = projectsNow.current ?? [];
      const view = [...list, ...targets].find((one) => one.slug === shown);
      const workspaceId = view?.workspace?.id ?? (lastShown.current.scope === sessionScope ? lastShown.current.workspaceId : null);
      goTo(projectToShow(list.filter((one) => !slugs.includes(one.slug)), null, null, workspaceId));
    },
    reset: () => {
      justStarted.current = null;
      lastVisit.current.clear();
      lastShown.current = { scope: sessionScope, slug: null, workspaceId: null };
      goTo(null);
    },
  };
}
