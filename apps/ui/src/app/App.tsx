import type { Link } from "../host/link";
import type { MachinesApi } from "../host/machines";
import type { NoticesApi } from "../host/notices";
import { insideTheShell, noticesApi } from "../host/tauriShell";
import type { UpdatesApi } from "../host/updates";
import { useApprovalReviews } from "./Board";
import { BrowserViewerModal } from "./browser";
import { InboxDialog } from "./Dialogs";
import { StartupNoticesDialog } from "./dialogs/StartupNoticesDialog";
import { useBoard, useProjects, useStatus } from "./hooks";
import { useProjectActs } from "./projectActs";
import { ProjectMenu } from "./ProjectMenu";
import { ProjectsSidebar } from "./ProjectsSidebar";
import { QuotaRail } from "./QuotaRail";
import type { RecoveryHandlers } from "./RecoveryActions";
import { TaskDrawer } from "./TaskDrawer";
import { useQuotaStatus } from "./useQuotaStatus";
import { BoardColumn } from "./window/BoardColumn";
import { HostDialog } from "./window/HostDialog";
import { machineSwitch } from "./window/machineSwitch";
import { ProjectDialog } from "./window/ProjectDialog";
import { projectMoves } from "./window/projectMoves";
import { ShellBanners } from "./window/ShellBanners";
import { TopBar } from "./window/TopBar";
import { useBrowserSignIn } from "./window/useBrowserSignIn";
import { useDesktopControl } from "./window/useDesktopControl";
import { useFoldedParents } from "./window/useFoldedParents";
import { useHost } from "./window/useHost";
import { useInbox } from "./window/useInbox";
import { useOverlays, type WindowDialog } from "./window/useOverlays";
import { useProjectMenu } from "./window/useProjectMenu";
import { useProjectsList } from "./window/useProjectsList";
import { useShownProject } from "./window/useShownProject";
import { useStartupNotices } from "./window/useStartupNotices";
import { useUpdates } from "./window/useUpdates";
import { useWorkspace } from "./window/useWorkspace";
import { WorkspaceColumns } from "./window/WorkspaceColumns";

/**
 * The window: projects sidebar on the left and a resizable, collapsible workspace:
 *   [Counsel (0..5)] | [Chief (always)] | [Board (always)] | [Terminals (closed until clicked)]
 * What it knows and does is in the hooks of `window/`, one for each concern; here they are put together.
 */
export function App({
  link,
  note,
  chooseFolder,
  machines,
  updates: updater,
  notices: noticesOf = insideTheShell() ? noticesApi : undefined,
}: {
  link: Link;
  note?: string;
  chooseFolder?: () => Promise<string | null>;
  machines?: MachinesApi;
  /** The desktop shell's own updater; absent in a browser and in tests. */
  updates?: UpdatesApi | undefined;
  notices?: NoticesApi | undefined;
}) {
  const [said, setSaid] = useStatus();

  // The host the window is on, and what is supervised on it.
  const host = useHost(link, machines);
  const { can, latched, sessionScope } = host;
  const quota = useQuotaStatus({ bridge: link, supported: can.quotaThresholds && !host.leaving, since: host.since, scope: sessionScope });
  const quotaSources = can.quotaThresholds ? quota.status?.sources ?? [] : [];
  const desktop = useDesktopControl({ link, host, onSaid: setSaid });
  const browser = useBrowserSignIn({ link, host, onSaid: setSaid });

  // Its projects, the one shown, and that one's board.
  const { projects, problem: projectsProblem } = useProjects(link, host.since, sessionScope);
  const overlays = useOverlays(projects, sessionScope, setSaid);
  const { dialog, setDialog, menu, setMenu } = overlays;
  const folds = useFoldedParents({ projects, hostId: latched.hostId, sessionScope });
  const shown = useShownProject({ projects, sessionScope, overlays, unfoldFor: folds.unfoldFor });
  const { project, openTask, setOpenTask } = shown;
  const { board: loaded, problem: boardProblem, refresh } = useBoard(link, project, host.since, sessionScope);
  // A project selection renders once before the previous watch is cleared.
  const board = loaded?.project.slug === project ? loaded : null;
  const task = board?.tasks.find((one) => one.id === openTask);
  const approvals = useApprovalReviews(link, sessionScope, host.state, board, host.leaving || boardProblem !== null);
  const inbox = useInbox(link, host, refresh);
  const workspace = useWorkspace({ board, project, openTask });
  const { folds: panels, foldPanel } = workspace.layout;

  // The list of projects on the left, its menu, and the acts on what is in it.
  const list = useProjectsList({ projects, folded: panels.projects, foldedParents: folds.ids, can });
  // One act at a time on each project of this host, from its card here or from the line over its board.
  const acts = useProjectActs(link, sessionScope, can.archive, () => host.canNow("project-archive"));
  const moves = projectMoves({ acts, list, shown, tellsClosed: can.routines, onChanged: refresh, onSaid: setSaid });
  const projectMenu = useProjectMenu({ projects, can, overlays, shown, list, moves });

  // What the shell tells of the app itself.
  const updates = useUpdates({ updates: updater, onOpen: () => setDialog({ kind: "updates" }), onSaid: setSaid });
  const notices = useStartupNotices(noticesOf);

  const machine = machineSwitch({
    link,
    machines,
    host,
    desktop,
    onLeft: () => {
      shown.reset();
      overlays.reset();
      workspace.reset();
      list.reset();
      acts.leave();
      inbox.shut();
      setSaid(null);
    },
    onSaid: setSaid,
  });

  const openInbox = () => {
    if (board) inbox.open(board.project.slug);
  };
  /**
   * From the inbox line: that project's Inbox, over that project. Where the read of another's is
   * still under way (its dialog shut meanwhile), that one is shown and the window goes to that
   * project, so the dialog and the board shown are of one project.
   */
  const openInboxOf = (slug: string) => {
    const to = inbox.open(slug);
    folds.unfoldFor(projects?.find((one) => one.slug === to));
    if (to !== project) shown.goTo(to);
    setDialog(null);
    setMenu(null);
  };
  /** Shuts a dialog, and gives the keyboard back to the item whose menu it was opened from. */
  const closeDialog = (opened: WindowDialog) => {
    if (!overlays.shut(opened) || !("fromMenu" in opened) || !opened.fromMenu) return;
    setTimeout(() => {
      if (overlays.dialogNow.current !== null) return;
      if ("parentKey" in opened && opened.parentKey) list.focusParent(opened.parentKey, opened.parentSection);
      else list.focusProject(opened.kind === "thread" ? opened.sourceSlug : opened.slug);
    });
  };

  const memberActions = {
    onChanged: refresh,
    onSaid: setSaid,
    onOpenTask: (one) => setOpenTask(one.id),
    onTeamSettings: (editMember) => board && setDialog({ kind: "settings", slug: board.project.slug, fromMenu: false, editMember }),
  } satisfies RecoveryHandlers;

  return (
    <div className="shell" data-projects={panels.projects ? "hidden" : "shown"} data-quota-rail={quotaSources.length > 0 ? "shown" : undefined}>
      <TopBar
        host={host}
        computerUse={desktop.computerUse}
        updates={updater ? updates : null}
        projects={projects}
        project={project}
        board={board}
        note={note}
        onSelectMachine={(id) => void machine.select(id)}
        onInbox={openInbox}
        onOpen={setDialog}
      />
      <ShellBanners
        host={host}
        computerUse={desktop.computerUse}
        browser={browser}
        updater={updater}
        updates={updates}
        notices={notices}
        projects={projects}
        project={project}
        board={board}
        onRetry={() => link.retryNow?.()}
        onInboxOf={openInboxOf}
        onOpen={setDialog}
      />
      {quotaSources.length > 0 ? (
        <QuotaRail
          sources={quotaSources}
          refreshingScopes={quota.refreshingScopes}
          onRefresh={quota.refresh}
          onConfigure={(scopeKey) => setDialog({ kind: "appSettings", section: "quota", quotaScope: scopeKey })}
        />
      ) : null}

      <ProjectsSidebar
        projects={projects}
        board={board}
        problem={projectsProblem}
        shown={project}
        folded={panels.projects}
        listHidden={panels.projects && !list.peek.open && !menu}
        rail={list.peek.rail}
        pending={acts.pending}
        canArchive={can.archive}
        canThreads={can.threads}
        tellsClosed={can.routines}
        archivedOpen={list.archivedOpen}
        foldedParents={folds.ids}
        preferredThread={shown.preferredThread}
        onArchivedOpen={list.setArchivedOpen}
        onToggleParentFold={folds.toggle}
        onFold={() => foldPanel("projects")}
        onSelect={(slug) => {
          if (panels.projects) list.peek.dismiss();
          shown.goTo(slug);
          setDialog(null);
        }}
        onMenu={(slug, x, y) => setMenu({ kind: "thread", slug, x, y })}
        onParentMenu={(parent, section, x, y, button) => {
          list.rememberParentButton(button);
          setMenu({ kind: "parent", parentKey: parent.key, section, x, y });
        }}
        onAct={(slug, act) => void moves.moveProject(slug, act)}
        onRemove={(slug) => overlays.openRemove(slug, { fromMenu: false })}
        onNewThread={(sourceSlug, parentKey) => {
          list.rememberParentButton("add");
          setDialog({ kind: "thread", mode: "new", sourceSlug, fromMenu: true, parentKey, parentSection: "open" });
        }}
      />

      <WorkspaceColumns
        bridge={link}
        host={host}
        board={board}
        workspace={workspace}
        recoveryActions={memberActions}
        boardColumn={
          <BoardColumn
            bridge={link}
            host={host}
            project={project}
            board={board}
            problem={boardProblem}
            workspace={workspace}
            actions={{
              ...memberActions,
              onOpenStack: (title, tasks) => setDialog({ kind: "stack", title, tasks: tasks.map((one) => one.id) }),
              onInbox: openInbox,
              approvals,
              projectActs: acts,
              logins: browser.logins,
            }}
          />
        }
      >
        {board && task ? (
          <TaskDrawer
            key={`${board.project.slug}:${task.id}`}
            bridge={link}
            board={board}
            task={task}
            onShowTerminal={workspace.showTerminal}
            onSaid={setSaid}
            onClose={() => setOpenTask(null)}
            onChanged={refresh}
            onOpenTask={setOpenTask}
            onOpenTeamInbox={(taskId) => setDialog({ kind: "teamInbox", taskId })}
          />
        ) : null}
        {said ? (
          <div className="status" role="status" aria-live="polite">
            <span className="status-text">{said}</span>
            <button type="button" className="status-dismiss" aria-label="Dismiss status message" onClick={() => setSaid(null)}>
              ×
            </button>
          </div>
        ) : null}
      </WorkspaceColumns>

      {menu && projectMenu.contents ? (
        <ProjectMenu {...projectMenu.contents} at={menu} onChoose={projectMenu.choose} onClose={projectMenu.close} />
      ) : null}
      {dialog ? (
        <>
          <ProjectDialog
            dialog={dialog}
            bridge={link}
            host={host}
            chooseFolder={chooseFolder}
            projects={projects}
            board={board}
            shown={shown}
            workspace={workspace}
            overlays={overlays}
            unfoldFor={folds.unfoldFor}
            onChanged={refresh}
            onSaid={setSaid}
            onClose={() => closeDialog(dialog)}
          />
          <HostDialog
            dialog={dialog}
            link={link}
            host={host}
            machines={machines}
            machineSwitch={machine}
            updater={updater}
            updates={updates}
            browser={browser}
            desktop={desktop}
            quota={quota}
            hasActiveAgents={Boolean(board?.members.some((m) => m.running))}
            onOpen={setDialog}
            onChanged={refresh}
            onSaid={setSaid}
            onClose={() => closeDialog(dialog)}
          />
        </>
      ) : null}
      {notices.modal.length > 0 && !dialog && !inbox.shown && !browser.viewerOpen ? (
        <StartupNoticesDialog items={notices.modal} onAction={notices.run} onClose={notices.close} />
      ) : null}
      {inbox.shown ? (
        <InboxDialog
          key={sessionScope}
          bridge={inbox.actions}
          shown={inbox.shown}
          // Only the shown inbox's project's: another project's board may be loaded meanwhile.
          board={board?.project.slug === inbox.shown.project ? board : null}
          pendingApprovals={(board?.project.slug === inbox.shown.project && board.pendingApprovals) || []}
          canDismiss={() => host.canNow("question-dismiss")}
          approvals={approvals}
          onSaid={setSaid}
          onShowTerminal={workspace.showTerminal}
          onOpenTask={setOpenTask}
          onOpenReport={can.routines ? (round) => setDialog({ kind: "routines", initialRound: round }) : undefined}
          onOpenRoutine={can.routines ? (id) => setDialog({ kind: "routines", initialRoutineId: id }) : undefined}
          onClose={inbox.shut}
          onChanged={inbox.onChanged}
        />
      ) : null}
      {browser.viewerShown ? (
        <BrowserViewerModal
          key={browser.reach}
          bridge={link}
          hostLabel={host.label}
          onClose={browser.closeViewer}
          onStopped={browser.viewerStopped}
        />
      ) : null}
    </div>
  );
}
