import { useCallback, useEffect, useRef, useState } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import { useLatest } from "../hooks";
import { keepFoldedParents, keptFoldedParents } from "../layout";

const foldIdOf = (one: ProjectView | undefined) => (one?.workspace === undefined ? null : String(one.workspace.id));

const foldIdsOf = (projects: readonly ProjectView[] | null): Set<string> | undefined =>
  projects ? new Set(projects.map(foldIdOf).filter((id) => id !== null)) : undefined;

/**
 * The parent projects folded in the list on the left, by the ID of each. Kept per `hostId` (never
 * `sessionScope`), so that reconnects, reloads and switching hosts leave them folded.
 */
export function useFoldedParents({
  projects,
  hostId,
  sessionScope,
}: {
  projects: readonly ProjectView[] | null;
  hostId: string | undefined;
  sessionScope: string;
}) {
  const [folded, setFolded] = useState(() => ({ hostId, ids: keptFoldedParents(hostId) }));
  if (folded.hostId !== hostId) {
    setFolded({ hostId, ids: keptFoldedParents(hostId) });
  }
  const projectsNow = useLatest(projects);
  const change = useCallback(
    (id: string, to: (was: boolean) => boolean) =>
      setFolded((was) => {
        const fold = to(was.ids.has(id));
        if (fold === was.ids.has(id)) return was;
        const ids = new Set(was.ids);
        if (fold) ids.add(id);
        else ids.delete(id);
        keepFoldedParents(was.hostId, ids, foldIdsOf(projectsNow.current));
        return { hostId: was.hostId, ids };
      }),
    [projectsNow],
  );
  const toggle = useCallback((id: string) => change(id, (was) => !was), [change]);
  /** Unfolds the parent that a thread is under, if it is under one. */
  const unfoldFor = useCallback(
    (one: ProjectView | undefined) => {
      const id = foldIdOf(one);
      if (id !== null) change(id, () => false);
    },
    [change],
  );

  // Auto-unfold a folded parent when a new thread is added to it (whether from this window or cf4 CLI).
  const seen = useRef<{ scope: string; hostId: string | undefined; slugs: Set<string> | null }>({ scope: sessionScope, hostId, slugs: null });
  useEffect(() => {
    const was = seen.current;
    // Never seed from `projects` on the render that switches host/scope: `useProjects` still holds
    // the previous host's list until its own reset effect commits `null`.
    if (was.hostId !== hostId || was.scope !== sessionScope || !projects) {
      seen.current = { scope: sessionScope, hostId, slugs: null };
      return;
    }
    seen.current = { scope: sessionScope, hostId, slugs: new Set(projects.map((one) => one.slug)) };
    if (!was.slugs) {
      return;
    }
    for (const one of projects) {
      if (!was.slugs.has(one.slug)) unfoldFor(one);
    }
  }, [projects, hostId, sessionScope, unfoldFor]);

  return { ids: folded.ids, toggle, unfoldFor };
}
