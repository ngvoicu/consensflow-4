import { useMemo } from "react";
import type { BoardView } from "../../bindings/BoardView";
import type { ProjectView } from "../../bindings/ProjectView";
import type { TaskView } from "../../bindings/TaskView";
import type { Bridge } from "../../host/bridge";
import { StackDialog } from "../Dialogs";
import {
  DescribeDialog,
  NewProjectDialog,
  ProjectMemoryDialog,
  ProjectSettingsDialog,
  RemoveProjectDialog,
  RenameDialog,
  RoutinesDialog,
  SpecsDialog,
  TeamInboxDialog,
  ThreadDialog,
} from "../ProjectDialogs";
import { projectSaid, selectParentThreads } from "../projectForms";
import type { Host } from "./useHost";
import type { Overlays, WindowDialog } from "./useOverlays";
import type { ShownProject } from "./useShownProject";
import type { Workspace } from "./useWorkspace";

/** The dialog open on a project, or to start one: on the project shown, or on one chosen in the list. */
export function ProjectDialog({
  dialog,
  bridge,
  host,
  chooseFolder,
  projects: list,
  board,
  shown,
  workspace,
  overlays,
  unfoldFor,
  onChanged,
  onSaid,
  onClose,
}: {
  dialog: WindowDialog;
  bridge: Bridge;
  host: Host;
  chooseFolder: (() => Promise<string | null>) | undefined;
  projects: ProjectView[] | null;
  board: BoardView | null;
  shown: ShownProject;
  workspace: Workspace;
  overlays: Overlays;
  /** Opens the parent project that a thread is under, in the list. */
  unfoldFor: (one: ProjectView | undefined) => void;
  onChanged: () => void;
  onSaid: (words: string) => void;
  onClose: () => void;
}) {
  const projects = list ?? [];
  const slug = "slug" in dialog ? dialog.slug : dialog.kind === "thread" ? dialog.sourceSlug : null;
  const of = list?.find((one) => one.slug === slug);
  // The threads a new one can be started from: those open beside it.
  const sources = useMemo(() => {
    if (!of) return [];
    return of.workspace === undefined ? [of] : selectParentThreads(list ?? [], { workspaceId: of.workspace.id }).open;
  }, [of, list]);

  const active = () => overlays.dialogNow.current === dialog && host.isSessionCurrent();
  const onStarted = (started: ProjectView, words: string) => {
    if (!active()) return;
    if (dialog.kind === "thread") unfoldFor(started);
    shown.started(started.slug);
    onSaid(words);
  };

  // On a project of the list, or to start one.
  switch (dialog.kind) {
    case "rename":
      return of ? (
        <RenameDialog
          bridge={bridge}
          project={of}
          projects={projects}
          workspace={Boolean(dialog.workspace)}
          isThread={!dialog.workspace && host.can.threads}
          onSaid={onSaid}
          onClose={onClose}
        />
      ) : null;
    case "describe":
      return of ? <DescribeDialog bridge={bridge} project={of} onSaid={onSaid} onClose={onClose} /> : null;
    case "thread":
      return of ? (
        <ThreadDialog
          bridge={bridge}
          mode={dialog.mode}
          source={of}
          sources={sources}
          onStarted={onStarted}
          onClose={onClose}
        />
      ) : null;
    case "remove":
      return dialog.targets.length > 0 ? (
        <RemoveProjectDialog
          key={[dialog.sessionScope, ...dialog.targets.map((one) => `${one.workspace?.id}:${one.slug}`)].join("\0")}
          bridge={bridge}
          session={{
            scope: host.sessionScope,
            hasShell: host.hasShell,
            connectionGen: host.connectionGen,
            active: () => host.sessionScope === dialog.sessionScope && active(),
          }}
          targets={dialog.targets}
          parentName={dialog.parentName}
          projects={projects}
          canThreads={host.can.threads}
          canNativeSpecs={host.can.nativeSpecs}
          onBusyChange={overlays.setRemoving}
          onRemoved={(words, removedSlugs) => {
            const removed = removedSlugs ?? dialog.targets.map((one) => one.slug);
            workspace.removed(removed);
            shown.removed(removed, dialog.targets);
            onSaid(words);
            onChanged();
          }}
          onClose={onClose}
        />
      ) : null;
    case "newProject":
      return (
        <NewProjectDialog
          bridge={bridge}
          existingProjects={projects}
          chooseFolder={host.isRemote ? undefined : chooseFolder}
          host={host.info}
          isRemote={host.isRemote}
          hostLabel={host.label}
          canContinueSessionId={host.can.continueSessionId}
          onStarted={onStarted}
          onClose={onClose}
        />
      );
  }

  // On the project shown, by its board.
  if (!board) {
    return null;
  }
  const { project } = board;
  switch (dialog.kind) {
    case "settings":
      return project.slug === dialog.slug ? (
        <ProjectSettingsDialog
          initialMember={dialog.editMember}
          bridge={bridge}
          board={board}
          projects={projects}
          canThreads={host.can.threads}
          host={host.info}
          hostLabel={host.label}
          canContinueSessionId={host.can.continueSessionId}
          onChanged={onChanged}
          onRemove={() => overlays.openRemove(project.slug, { fromMenu: dialog.fromMenu }, { boardProject: project })}
          onRenamed={(from, to) => workspace.renamed(project.slug, from, to)}
          onClose={onClose}
        />
      ) : null;
    case "teamInbox":
      return (
        <TeamInboxDialog
          key={`${project.slug}:${dialog.taskId ?? ""}`}
          bridge={bridge}
          board={board}
          initialTaskId={dialog.taskId}
          onOpenTask={(taskId) => {
            onClose();
            shown.setOpenTask(taskId);
          }}
          onClose={onClose}
        />
      );
    case "specs":
      return (
        <SpecsDialog
          bridge={bridge}
          projectSlug={project.slug}
          projectName={projectSaid(projects, project)}
          archived={Boolean(project.archived)}
          onChanged={onChanged}
          onClose={onClose}
        />
      );
    case "memory":
      return (
        <ProjectMemoryDialog
          key={project.slug}
          bridge={bridge}
          projectSlug={project.slug}
          projectName={projectSaid(projects, project)}
          archived={Boolean(project.archived)}
          change={board.change}
          onClose={onClose}
        />
      );
    case "routines":
      return host.can.routines ? (
        <RoutinesDialog
          key={`${project.slug}:${dialog.initialRound ?? ""}:${dialog.initialRoutineId ?? ""}`}
          bridge={bridge}
          project={project}
          projects={projects}
          members={board.members}
          change={board.change}
          canHostCapabilities={host.can.hostCapabilities}
          canOnDemand={host.can.onDemandRoutines}
          initialRound={dialog.initialRound}
          initialRoutineId={dialog.initialRoutineId}
          onClose={onClose}
        />
      ) : null;
    case "stack":
      return (
        <StackDialog
          title={dialog.title}
          tasks={dialog.tasks.map((id) => board.tasks.find((one) => one.id === id)).filter((one): one is TaskView => one !== undefined)}
          members={board.members}
          onOpen={(one) => {
            onClose();
            shown.setOpenTask(one.id);
          }}
          onClose={onClose}
        />
      );
    default:
      return null;
  }
}
