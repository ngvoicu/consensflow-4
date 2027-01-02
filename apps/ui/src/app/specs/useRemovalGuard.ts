import { useCallback, useLayoutEffect, useMemo, useRef } from "react";
import type { ProjectView } from "../../bindings/ProjectView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { useLatest } from "../hooks";
import { hasSiblingThreads, storeOf, storesLeaving } from "../projectForms";

/** The window checks the link itself too, since its identity can change before React redraws. */
export interface RemovalSession {
  scope: string;
  hasShell: boolean;
  connectionGen: number | undefined;
  active: () => boolean;
}

/** Validate only the part still to be removed. Completed threads can already be gone from the list. */
export function useRemovalGuard(
  bridge: Bridge,
  session: RemovalSession | undefined,
  snapshot: {
    list: readonly ProjectView[];
    /** One thread for each store that was to go when the dialog opened. Every other store was to stay. */
    leaving: readonly ProjectView[];
    sessionScope: string | undefined;
    connectionGen: number | undefined;
  },
  projects: readonly ProjectView[],
) {
  const { list, leaving, sessionScope, connectionGen } = snapshot;
  const now = useLatest({ projects, session });
  const mounted = useRef(true);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  const sessionProblem = useCallback(() => {
    const live = now.current.session;
    if (!mounted.current || live?.scope !== sessionScope || live?.active() === false) {
      return "Removal stopped. The original host is no longer connected. Check the connection and try again.";
    }
    if ((live?.hasShell && connectionGen === undefined) || live?.connectionGen !== connectionGen) {
      return "Removal stopped. The desktop connection could not be verified. Close this dialog and try again.";
    }
    return null;
  }, [now, sessionScope, connectionGen]);

  // The host can announce a deletion before replying. Exclude only the confirmed prefix
  // and the removal actually sent. A missing later slug may be reused by an unrelated thread.
  const next = useRef(0);
  const invalidatedReason = useRef<string | null>(null);
  const expected = useMemo(() => new Set(leaving.map(storeOf)), [leaving]);
  const targetProblem = useCallback((listed: readonly ProjectView[], keepSiblings: boolean) => {
    if (invalidatedReason.current) return invalidatedReason.current;
    const unexpected = new Set(storesLeaving(listed, list).map(storeOf).filter((store) => !expected.has(store)));
    for (const target of list.slice(next.current)) {
      const live = listed.find((one) => one.slug === target.slug);
      if (!live || live.workspace?.id !== target.workspace?.id || live.storeId !== target.storeId) {
        invalidatedReason.current = `Removal stopped. “${target.slug}” is no longer in the original project. Close this dialog and check the project list.`;
        return invalidatedReason.current;
      }
      if (unexpected.has(storeOf(target))) {
        return "The memory and specs would now be removed too. Close this dialog and review the project before removing it.";
      }
      if (keepSiblings && !hasSiblingThreads(listed, target)) {
        return "This is now the last thread. Close this dialog and review the project before removing it.";
      }
    }
    return null;
  }, [list, expected]);

  const check = useCallback(
    (keepSiblings = false) => sessionProblem() ?? targetProblem(now.current.projects, keepSiblings),
    [sessionProblem, targetProblem, now],
  );

  // The sidebar's last notification can lag a replacement. Ask the originating connection
  // for the actual list before each export, save or delete, then check again after the wait.
  const run = async <T>(keepSiblings: boolean, step: () => Promise<T>): Promise<T | { ok: false; why: string }> => {
    const before = check(keepSiblings);
    if (before) return { ok: false, why: before };
    if (!session) return step();
    const answer = await ask(bridge, null, { call: "projectList" }, connectionGen);
    const changed = check(keepSiblings);
    if (changed) return { ok: false, why: changed };
    if (!answer.ok) return answer;
    if (answer.reply.reply !== "projects") return { ok: false, why: "Could not verify the project list. Try again." };
    const mismatch = targetProblem(answer.reply.projects, keepSiblings);
    return mismatch ? { ok: false, why: mismatch } : step();
  };

  const remove = (item: ProjectView, keepSiblings: boolean) => run(keepSiblings, async () => {
    next.current += 1;
    // The host holds the removal to what was confirmed here, as the list read above can be out of date by now.
    const answer = await ask(bridge, item.slug, {
      call: "projectRemove",
      ...(item.storeId === undefined ? {} : { expected_store_id: item.storeId }),
      allow_delete_store: expected.has(storeOf(item)),
    }, connectionGen);
    if (answer.ok && answer.reply.reply === "projectRemoved") {
      const removed = answer.reply.project;
      if (removed.slug === item.slug && removed.workspace?.id === item.workspace?.id) {
        return { ok: true as const, allEnded: answer.reply.all_ended };
      }
    }
    next.current -= 1;
    if (!answer.ok) return answer;
    invalidatedReason.current = "The host did not confirm the requested removal. Close this dialog and check the project list.";
    return { ok: false as const, why: invalidatedReason.current };
  });

  return { check, run, remove, mounted, sessionProblem };
}
