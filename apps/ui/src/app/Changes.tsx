import { useEffect, useState } from "react";
import type { WorktreeDiff } from "../bindings/WorktreeDiff";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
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

/** What a task changed in its own copy, against the commit it began from. */
export function Changes({ bridge, project, taskId, asOf }: { bridge: Bridge; project: string; taskId: string; asOf: number }) {
  const [diff, setDiff] = useState<WorktreeDiff | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    void ask(bridge, project, { call: "taskDiff", task_id: taskId }).then((answer) => {
      if (!current) {
        return;
      }
      if (answer.ok && answer.reply.reply === "diff") {
        setDiff(answer.reply.diff);
        setProblem(null);
      } else {
        setProblem(answer.ok ? "the board answered something else" : answer.why);
      }
    });
    return () => {
      current = false;
    };
  }, [bridge, project, taskId, asOf]);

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
  if (diff.files.length === 0) {
    return <p className="drawer-hint">Nothing is changed in the copy yet.</p>;
  }
  return (
    <>
      <ul className="changed-files" aria-label={`${diff.files.length} file${diff.files.length === 1 ? "" : "s"} changed on ${diff.branch}`}>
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
