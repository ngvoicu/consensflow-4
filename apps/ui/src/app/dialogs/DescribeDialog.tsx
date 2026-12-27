import type { ProjectView } from "../../bindings/ProjectView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { DESCRIPTION_MOST, projectTitle } from "../projectForms";
import { FieldDialog } from "./FieldDialog";

/** One line under a thread's name in the list, the person's alone. */
export function DescribeDialog({ bridge, project, onSaid, onClose }: { bridge: Bridge; project: ProjectView; onSaid: (words: string) => void; onClose: () => void }) {
  return (
    <FieldDialog
      title="Thread description"
      help="One line under the thread name in the sidebar. Only you see it and no agent is told it. Leave it empty to remove it."
      label="Description"
      start={project.description ?? ""}
      most={DESCRIPTION_MOST}
      required={false}
      save="Save"
      onSave={async (text) => {
        const answer = await ask(bridge, project.slug, { call: "projectDescribe", description: text.trim() });
        if (!answer.ok) {
          return answer.why;
        }
        if (answer.reply.reply === "projectDescribed") {
          const now = answer.reply.project;
          onSaid(now.description === null ? `${projectTitle(now)} has no description.` : `The description of ${projectTitle(now)} is saved.`);
        }
        return null;
      }}
      onClose={onClose}
    />
  );
}
