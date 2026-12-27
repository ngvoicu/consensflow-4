import { PROJECT_ACTS, type ProjectAct, type ProjectActs, runParentAct } from "../projectActs";
import { type ParentProject, selectParentThreads, threadLabel } from "../projectForms";
import type { ParentSection } from "./useOverlays";
import type { ProjectsList } from "./useProjectsList";
import type { ShownProject } from "./useShownProject";

export type ProjectMoves = ReturnType<typeof projectMoves>;

/**
 * The acts that move a project's card to another group: Close to Closed, Resume to Active,
 * Archive to Archived, and Restore back to Closed, starting nothing. Archived while it is the one
 * shown, the window goes to the next project still in use, and what was open on the archived one
 * is shut. An answer that comes after the window went to another host changes nothing here.
 */
export function projectMoves({
  acts,
  list,
  shown,
  tellsClosed,
  onChanged,
  onSaid,
}: {
  acts: ProjectActs;
  list: ProjectsList;
  shown: ShownProject;
  /** Whether the host tells a closed project from a paused one. */
  tellsClosed: boolean;
  onChanged: () => void;
  onSaid: (words: string) => void;
}) {
  return {
    moveProject: async (slug: string, act: ProjectAct) => {
      const move = list.moveOfProject(slug, PROJECT_ACTS[act].to);
      const asked = acts.run(slug, act);
      if (!asked) {
        return;
      }
      list.follow(move);
      const result = await asked;
      if (!result?.ok) {
        // This card stays where it is, or its answer is of a host the window has left.
        list.unfollow(move);
      }
      if (!result) {
        return;
      }
      if (result.words !== null) {
        onSaid(result.words);
      }
      if (result.ok && act === "archive") {
        shown.archived([slug]);
      }
      onChanged();
    },
    /** The same, of the threads of a parent project that the act is for, one after another. */
    moveParent: async (parent: ParentProject, section: ParentSection, act: Exclude<ProjectAct, "resume">) => {
      const { closable, open, archived } = selectParentThreads(parent.threads, { tellsClosed });
      const targets = { close: closable, archive: open, restore: archived }[act];
      if (targets.length === 0) return;
      const move = list.moveOfParent(parent.key, section, targets.map((one) => one.slug), PROJECT_ACTS[act].to);
      list.follow(move);
      const outcome = await runParentAct(
        acts,
        targets.map((one) => ({ slug: one.slug, label: threadLabel(parent.threads, one) })),
        act,
      );
      if (outcome.leftHost || outcome.succeeded.length < targets.length) {
        list.unfollow(move);
      }
      if (outcome.leftHost) {
        return;
      }
      if (outcome.words !== null) {
        onSaid(outcome.words);
      }
      if (act === "archive") {
        shown.archived(outcome.succeeded);
      }
      onChanged();
    },
  };
}
