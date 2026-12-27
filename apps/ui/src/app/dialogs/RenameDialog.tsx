import type { ProjectView } from "../../bindings/ProjectView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { NAME_MOST, threadLabel, threadName } from "../projectForms";
import { FieldDialog } from "./FieldDialog";

/** Rename a project, a thread, or a parent project (`workspace: true`). Its folder and short name stay. */
export function RenameDialog({
  bridge,
  project,
  projects = [],
  workspace = false,
  isThread = false,
  onSaid,
  onClose,
}: {
  bridge: Bridge;
  project: ProjectView;
  projects?: readonly ProjectView[];
  /** When true, renames the parent workspace across all of its threads (`workspace: true`). */
  workspace?: boolean;
  /** When true (and `workspace` is false), labels the dialog as renaming a thread. */
  isThread?: boolean;
  onSaid: (words: string) => void;
  onClose: () => void;
}) {
  const displayName = (one: ProjectView) => {
    if (workspace) return one.workspace?.name ?? one.name;
    return isThread ? threadName(one) : one.name;
  };
  const initialName = displayName(project);
  const label = isThread ? threadLabel(projects, project) : initialName;
  const title = isThread ? "Rename thread" : "Rename project";
  const help = workspace
    ? "Threads that match the project name appear as Main and follow future project renames. Folders and cf4 slugs stay the same."
    : isThread
      ? `Renaming ${label} keeps the project name and folder. A thread named after its project appears as Main. For cf4 it stays ${project.slug}.`
      : `The name shows in the list and over the board. The project's folder stays where it is, and so does everything in it. For cf4 it stays ${project.slug}.`;
  return (
    <FieldDialog
      title={title}
      help={help}
      label="Name"
      start={initialName}
      most={NAME_MOST}
      required
      save="Rename"
      onSave={async (text) => {
        // Main can be the display name of a thread stored under the workspace name.
        if (isThread && text.trim() === initialName) return null;
        const answer = await ask(
          bridge,
          project.slug,
          workspace ? { call: "projectRename", name: text.trim(), workspace: true } : { call: "projectRename", name: text.trim() },
        );
        if (!answer.ok) {
          return answer.why;
        }
        if (answer.reply.reply === "projectRenamed") {
          const { project: now, was } = answer.reply;
          const nowName = isThread ? threadLabel(projects, now) : displayName(now);
          const previous = isThread ? label : was;
          onSaid(previous === nowName ? `${nowName} keeps its name.` : `${previous} is now ${nowName}.`);
        }
        return null;
      }}
      onClose={onClose}
    />
  );
}
