import { useEffect, useState } from "react";
import type { WorktreeDiff } from "../bindings/WorktreeDiff";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { Chip, Label, Problem } from "./parts";

/** How a line of a patch is shown: by the sign git puts before it. */
export function lineLook(line: string): string {
  if (line.startsWith("+++") || line.startsWith("---") || line.startsWith("diff --git") || line.startsWith("index ")) {
    return "text-muted";
  }
  if (line.startsWith("@@")) {
    return "text-brand";
  }
  if (line.startsWith("+")) {
    return "text-good bg-good/5";
  }
  if (line.startsWith("-")) {
    return "text-bad bg-bad/5";
  }
  return "text-soft";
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
    return <div className="text-sm text-muted">Reading the changes…</div>;
  }
  if (diff.files.length === 0) {
    return <div className="text-sm text-muted">Nothing is changed in the copy yet.</div>;
  }
  return (
    <div className="flex flex-col gap-3">
      <div>
        <Label>
          {diff.files.length} file{diff.files.length === 1 ? "" : "s"} · {diff.branch}
        </Label>
        <ul className="flex flex-col gap-1">
          {diff.files.map((file) => (
            <li key={file.path} className="flex items-center gap-2 font-mono text-xs text-soft">
              <Chip tone={file.kind === "deleted" ? "bad" : file.kind === "modified" || file.kind === "renamed" ? "warn" : "good"}>{file.kind}</Chip>
              <span className="truncate">{file.path}</span>
            </li>
          ))}
        </ul>
      </div>
      <pre className="overflow-x-auto rounded-md border border-line bg-canvas p-3 font-mono text-xs leading-5">
        {diff.patch.split("\n").map((line, at) => (
          <div key={at} className={`whitespace-pre px-1 ${lineLook(line)}`}>
            {line === "" ? " " : line}
          </div>
        ))}
      </pre>
    </div>
  );
}
