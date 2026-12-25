// The acts that move a project between its groups (`m-4335`): Close to Closed, Resume to Active,
// Archive to Archived, and Restore back to Closed, starting nothing. One is under way on a project
// at a time, whichever control asked for it: its card on the left and the line over its board
// share what is under way, so neither sends what the other already did.

import { useRef, useState } from "react";
import { type Asked, ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import type { ProjectGroups } from "./projectForms";

/** What is done with a project at one press. Delete is not one: it asks first, in its own dialog. */
export type ProjectAct = "close" | "resume" | "archive" | "restore";

/** Each act: its name, what it is called while under way, what it asks of the host, and the group its project is listed in after. */
export const PROJECT_ACTS: Record<
  ProjectAct,
  { name: string; doing: string; call: "projectClose" | "projectResume" | "projectArchive" | "projectRestore"; to: keyof ProjectGroups }
> = {
  close: { name: "Close", doing: "Closing…", call: "projectClose", to: "closed" },
  resume: { name: "Resume", doing: "Resuming…", call: "projectResume", to: "active" },
  archive: { name: "Archive", doing: "Archiving…", call: "projectArchive", to: "archived" },
  restore: { name: "Restore", doing: "Restoring…", call: "projectRestore", to: "closed" },
};

/** What came of an act: whether the host did it, and what there is to say of it, if anything. */
export interface ProjectActResult {
  ok: boolean;
  words: string | null;
}

export interface ProjectActs {
  /** Whether the host archives projects (`project-archive`), as the window last drew it: Archive and Restore are offered only then. */
  canArchive: boolean;
  /** The act under way, by the slug of each project that has one. */
  pending: ReadonlyMap<string, ProjectAct>;
  /**
   * Asks the host to do `act` on the project `slug`. `null`, at once, where an act is already
   * under way on that project: nothing is asked, and the press that started it says what came of it.
   * Answered `null` where the window went to another host meanwhile: that answer is the host's
   * it left, and nothing here is its to say or change.
   */
  run: (slug: string, act: ProjectAct) => Promise<ProjectActResult | null> | null;
  /**
   * The window turns from the host it is on, at this moment and before it is drawn again: nothing
   * is under way any more, and the answers still to come from that host are no one's.
   */
  leave: () => void;
}

const NONE: ReadonlyMap<string, ProjectAct> = new Map();

/** What there is to say of the host's answer: why it refused, or what it did not finish. */
function wordsOf(answer: Asked): string | null {
  if (!answer.ok) {
    return answer.why;
  }
  const { reply } = answer;
  if (reply.reply === "projectClosed" && !reply.all_ended) {
    return "Closed, and something a terminal started could not be ended: look at that team member's line.";
  }
  if (reply.reply === "projectResumed" && reply.not_started.length > 0) {
    return `Not started: ${reply.not_started.map((one) => `@${one.member} (${one.why})`).join("; ")}`;
  }
  return null;
}

/**
 * The acts on the projects of the host behind `bridge`, for every control that offers them.
 * `scope` is the host connected to: what is under way is that host's alone, so another machine's
 * project of the same slug is neither held by it nor changed by its answer. A window that knows
 * the moment it turns to another host says so (`leave`), ahead of being drawn on the new one.
 *
 * `canArchive` is what the host said when the window was last drawn, and `canArchiveNow` asks the
 * live link again at a press: the host can change in between. Drawn with neither, as a board is
 * without its window, nothing is known to archive.
 */
export function useProjectActs(bridge: Bridge, scope: string, canArchive = false, canArchiveNow: () => boolean = () => canArchive): ProjectActs {
  // What is under way with the host of `scope`, told at the press itself, before the window is
  // drawn again: a second press finds it here. Another host starts with nothing under way.
  const session = useRef({ scope, underWay: new Map<string, ProjectAct>() });
  if (session.current.scope !== scope) {
    session.current = { scope, underWay: new Map() };
  }
  const [drawn, setDrawn] = useState<{ of: object; pending: ReadonlyMap<string, ProjectAct> }>({ of: session.current, pending: NONE });
  const run = (slug: string, act: ProjectAct) => {
    const asked = session.current;
    if (asked.underWay.has(slug)) {
      return null;
    }
    if ((act === "archive" || act === "restore") && !canArchiveNow()) {
      return Promise.resolve({ ok: false, words: "This host does not support archiving projects. Nothing was sent." });
    }
    asked.underWay.set(slug, act);
    setDrawn({ of: asked, pending: new Map(asked.underWay) });
    return ask(bridge, slug, { call: PROJECT_ACTS[act].call }).then((answer) => {
      if (session.current !== asked) {
        return null;
      }
      asked.underWay.delete(slug);
      setDrawn({ of: asked, pending: new Map(asked.underWay) });
      return { ok: answer.ok, words: wordsOf(answer) };
    });
  };
  const leave = () => {
    session.current = { scope, underWay: new Map() };
    setDrawn({ of: session.current, pending: NONE });
  };
  return { canArchive, pending: drawn.of === session.current ? drawn.pending : NONE, run, leave };
}

const PAST_TENSE: Record<ProjectAct, { done: string; participle: string }> = {
  close: { done: "Closed", participle: "closed" },
  resume: { done: "Resumed", participle: "resumed" },
  archive: { done: "Archived", participle: "archived" },
  restore: { done: "Restored", participle: "restored" },
};

/** Outcome of a sequential parent-level loop (`Close all`, `Archive`, `Restore`). */
export interface ParentActOutcome {
  /** Thread slugs that succeeded before stopping (or all targets on full success). */
  succeeded: string[];
  /** Human-readable status when an error stopped the loop or a thread reported a warning. */
  words: string | null;
  /** True when the window left the host mid-loop and nothing further should change here. */
  leftHost: boolean;
}

/**
 * Runs `act` thread-by-thread via `acts.run`, stopping on the first refusal or error (or host
 * departure) so each row reflects its own progress and partial completions are reported clearly.
 */
export async function runParentAct(
  acts: Pick<ProjectActs, "run">,
  targets: readonly { slug: string; label: string }[],
  act: ProjectAct,
): Promise<ParentActOutcome> {
  const succeeded: string[] = [];
  const notes: string[] = [];
  const total = targets.length;
  const { done, participle } = PAST_TENSE[act];
  for (const target of targets) {
    const asked = acts.run(target.slug, act);
    if (!asked) {
      const prefix = succeeded.length > 0 ? `${done} ${succeeded.length} of ${total} threads. ` : "";
      return {
        succeeded,
        words: `${prefix}${target.label} was not ${participle}: another action is already under way on it.`,
        leftHost: false,
      };
    }
    const result = await asked;
    if (result === null) {
      return { succeeded, words: null, leftHost: true };
    }
    if (!result.ok) {
      const why = result.words ?? "the host refused";
      const prefix = succeeded.length > 0 ? `${done} ${succeeded.length} of ${total} threads. ` : "";
      return {
        succeeded,
        words: `${prefix}${target.label} was not ${participle}: ${why}`,
        leftHost: false,
      };
    }
    succeeded.push(target.slug);
    if (result.words) {
      notes.push(`${target.label}: ${result.words}`);
    }
  }
  return {
    succeeded,
    words: notes.length > 0 ? notes.join(" ") : null,
    leftHost: false,
  };
}
