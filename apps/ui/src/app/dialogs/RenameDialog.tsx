import type { ProjectView } from "../../bindings/ProjectView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { NAME_MOST } from "../projectForms";
import { FieldDialog } from "./FieldDialog";

/** Rename a project, a thread, or a multi-thread parent project (`workspace: true`). Its folder and short name stay. */
export function RenameDialog({
  bridge,
  project,
  workspace = false,
  isThread = false,
  onSaid,
  onClose,
}: {
  bridge: Bridge;
  project: ProjectView;
  /** When true, renames the parent workspace across all of its threads (`workspace: true`). */
  workspace?: boolean;
  /** When true (and `workspace` is false), labels the dialog as renaming a thread of a multi-thread project. */
  isThread?: boolean;
  onSaid: (words: string) => void;
  onClose: () => void;
}) {
  const initialName = workspace ? (project.workspace?.name ?? project.name) : project.name;
  const title = workspace ? "Rename project" : isThread ? "Rename thread" : "Rename project";
  const help = workspace
    ? "The project name shown over all of its threads. Threads that still carry the old name are renamed too. Folders and cf4 slugs stay as they are."
    : isThread
      ? `The thread's name in the sidebar and over its board. Its folder stays where it is. For cf4 it stays ${project.slug}.`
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
          const nowName = workspace ? (now.workspace?.name ?? now.name) : now.name;
          onSaid(was === nowName ? `${nowName} keeps its name.` : `${was} is now ${nowName}.`);
        }
        return null;
      }}
      onClose={onClose}
    />
  );
}
