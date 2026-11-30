import { useEffect, useState } from "react";
import type { WorktreeDiff } from "../bindings/WorktreeDiff";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import type { ShownEvent } from "../state/shownWork";
import { Problem } from "./parts";

/** What a line of a patch is, by the sign git puts before it. */
export type PatchLine = "file" | "place" | "added" | "removed" | "same";

export function lineKind(line: string): PatchLine {
  if (line.startsWith("+++") || line.startsWith("---") || line.startsWith("diff --git") || line.startsWith("index ")) {
    return "file";
  }
  if (line.startsWith("@@")) {
    return "place";
  }
  if (line.startsWith("+")) {
    return "added";
  }
  if (line.startsWith("-")) {
    return "removed";
  }
  return "same";
}

/**
 * What a task changed in its own copy, against the commit it began from.
 *
 * `onWork` is told which work is on the screen: Accept names it. The changes are read again
 * whenever `asOf` changes, and the window keeps the name of what it draws: the host is asked
 * not to write these looks down as the person's.
 */
export function Changes({ bridge, project, taskId, asOf, onWork }: { bridge: Bridge; project: string; taskId: string; asOf: number; onWork: (event: ShownEvent) => void }) {
  const [diff, setDiff] = useState<WorktreeDiff | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    void ask(bridge, project, { call: "taskDiff", task_id: taskId, kept_by_caller: true }).then((answer) => {
      if (!current) {
        return;
      }
      if (answer.ok && answer.reply.reply === "diff") {
        // Drawn and named in one step: the name is never of changes that are not drawn.
        setDiff(answer.reply.diff);
        setProblem(null);
        onWork({ kind: "shown", work: answer.reply.shown });
      } else {
        setProblem(answer.ok ? "the board answered something else" : answer.why);
        // Off the screen, and not by the person's hand: what comes next is compared with
        // what was there.
        onWork({ kind: "unreadable" });
      }
    });
    return () => {
      current = false;
    };
  }, [bridge, project, taskId, asOf, onWork]);
  // Folded shut or gone with its drawer, nothing of it is on the screen.
  useEffect(() => () => onWork({ kind: "hidden" }), [onWork]);

  if (problem) {
    return <Problem>{problem}</Problem>;
  }
  if (!diff) {
    return <p className="drawer-hint">Reading the changes…</p>;
  }
  return <ChangesOf diff={diff} />;
}

/** A task's changes as they were read: its files, then the patch. */
export function ChangesOf({ diff }: { diff: WorktreeDiff }) {
  // What the patch does not show (lent files that were staged, a repository of its own
  // inside the copy) is said first, whether or not anything else is changed.
  const notes = diff.notes.map((note) => (
    <p key={note} className="changes-note" role="note">
      {note}
    </p>
  ));
  if (diff.withheld) {
    // Not drawn, which is another thing than nothing being changed: the notes say why.
    return (
      <>
        {notes}
        <p className="drawer-hint">Its changes are not shown.</p>
      </>
    );
  }
  if (diff.files.length === 0) {
    return (
      <>
        {notes}
        {/* What an accept would do, which is what is known: not that the copy holds no change. */}
        <p className="drawer-hint">Its work would change nothing in the project.</p>
      </>
    );
  }
  return (
    <>
      {notes}
      {/* The task and how many: no branch (the work may be on another than the task's own),
          and no word of what an accept would do (a picture of work that conflicts is not that). */}
      <ul className="changed-files" aria-label={`${diff.taskId}: ${diff.files.length} file${diff.files.length === 1 ? "" : "s"}`}>
        {diff.files.map((file) => (
          <li key={file.path} data-kind={file.kind}>
            <span className="changed-kind">{file.kind}</span>
            <span className="changed-path">{file.path}</span>
          </li>
        ))}
      </ul>
      <pre className="patch">
        {diff.patch.split("\n").map((line, at) => (
          <span key={at} className="patch-line" data-line={lineKind(line)}>
            {line === "" ? " " : line}
          </span>
        ))}
      </pre>
    </>
  );
}
