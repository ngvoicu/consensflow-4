import { type CSSProperties, type KeyboardEvent, type PointerEvent, useCallback, useEffect, useRef, useState } from "react";
import type { TaskView } from "../bindings/TaskView";
import type { Link } from "../host/link";
import type { MachinesApi, MachinesState } from "../host/machines";
import { BoardPage } from "./Board";
import { ask } from "../host/board";
import { InboxDialog, NewTaskDialog, StackDialog } from "./Dialogs";
import { AddMachineDialog } from "./dialogs/AddMachineDialog";
import { MachineSettingsDialog } from "./dialogs/MachineSettingsDialog";
import { Dock } from "./Dock";
import { useBoard, useLinkState, useProjects } from "./hooks";
import { waitingForYou } from "./lanes";
import { boardWithin, type Folds, keep, keepFolds, kept, keptFolds, keptShare, type Panel, SHARE, shareFor, toggled } from "./layout";
import { MachineSwitcher } from "./MachineSwitcher";
import { FoldButton, Problem } from "./parts";
import { DescribeDialog, NewProjectDialog, ProjectSettingsDialog, RenameDialog } from "./ProjectDialogs";
import { isMenuKey, projectToShow, takesTasks } from "./projectForms";
import { type Back, type ProjectAction, ProjectMenu } from "./ProjectMenu";
import { InboxRead, type InboxShown } from "../state/inboxRead";
import { TaskDrawer } from "./TaskDrawer";

/**
 * The window: the projects on the left, one project's board, and its terminals on the
 * right. Either side folds away to a rail; the divider between the board and the terminals
 * sets how they share the width.
 */
export function App({
  link,
  note,
  chooseFolder,
  machines,
}: {
  link: Link;
  note?: string;
  chooseFolder?: () => Promise<string | null>;
  machines?: MachinesApi;
}) {
  const state = useLinkState(link);
  const [machinesState, setMachinesState] = useState<MachinesState>({
    activeMachineId: "local",
    connectionGen: 1,
    appVersion: "",
    minProtocol: 15,
    maxProtocol: 15,
    machines: [],
  });
  const [switchingMachine, setSwitchingMachine] = useState(false);
  const [stagedUpdateByMachine, setStagedUpdateByMachine] = useState<Record<string, boolean>>({});
  const connectedHost = state.kind === "connected" ? state.host : undefined;
  const activeMachineId = machinesState.activeMachineId;
  const activeProfile =
    activeMachineId === "local" ? null : machinesState.machines.find((m) => m.id === activeMachineId) ?? null;
  const isRemote = activeMachineId !== "local";
  const activeMachineLabel = activeProfile ? activeProfile.label : "Local";
  const sessionScope = `${activeMachineId}:${machinesState.connectionGen}:${connectedHost?.hostId ?? ""}`;
  const since = state.kind === "connected" ? state.since : null;
  const { projects, problem: projectsProblem } = useProjects(link, since, sessionScope);
  const [project, setProject] = useState<string | null>(null);
  const { board, problem: boardProblem, refresh } = useBoard(link, project, since, sessionScope);
  // The workers' terminals the person asked to see, for each project: a terminal shown
  // stays shown across a switch of project and back.
  const [shownIn, setShownIn] = useState<Record<string, string[]>>({});
  // The terminal to bring into view: a member's, or one task's of a member that takes tasks.
  const [reveal, setReveal] = useState<{ member: string; task: string | null; n: number } | null>(null);
  const [openTask, setOpenTask] = useState<string | null>(null);
  const [dialog, setDialog] = useState<
    | { kind: "new" }
    | { kind: "stack"; title: string; tasks: string[] }
    | { kind: "newProject" }
    | { kind: "addMachine" }
    | { kind: "machineSettings" }
    /** A project's own dialog; `fromMenu` when its menu opened it, and the keyboard goes back to the project. */
    | { kind: "rename" | "describe" | "settings"; slug: string; fromMenu: boolean }
    | null
  >(null);
  // The menu of a project in the list, open at a place in the window.
  const [menu, setMenu] = useState<{ slug: string; x: number; y: number } | null>(null);
  // What came of the last thing the person did to a project, said at the foot of the board.
  const [said, setSaid] = useState<string | null>(null);
  const [closing, setClosing] = useState(false);
  const [folds, setFolds] = useState<Folds>(keptFolds);
  const [share, setShare] = useState<number | null>(() => keptShare(kept(SHARE)));
  const [resizing, setResizing] = useState(false);
  // The person's inbox is read once, where its answer is never dropped, and shown as read.
  const [inboxShown, setInboxShown] = useState<InboxShown>(null);
  const refreshNow = useRef(refresh);
  refreshNow.current = refresh;
  const inboxRead = useRef<InboxRead | null>(null);
  inboxRead.current ??= new InboxRead({ bridge: link, onShown: setInboxShown, onRead: () => refreshNow.current() });
  const openInbox = () => {
    if (board) {
      inboxRead.current?.open(board.project.slug);
    }
  };
  const main = useRef<HTMLElement>(null);
  const boardBox = useRef<HTMLElement>(null);

  const refreshMachines = useCallback(async () => {
    if (!machines) {
      return;
    }
    try {
      const next = await machines.list();
      setMachinesState(next);
    } catch {
      // Non-fatal: switcher keeps Local until registry loads.
    }
  }, [machines]);

  useEffect(() => {
    void refreshMachines();
  }, [refreshMachines]);

  const resetSessionView = () => {
    justStarted.current = null;
    setProject(null);
    setOpenTask(null);
    setShownIn({});
    setReveal(null);
    setDialog(null);
    setMenu(null);
    setSaid(null);
    inboxRead.current?.shut();
    setInboxShown(null);
  };

  const selectMachine = async (machineId: string) => {
    if (!machines) {
      return;
    }
    setSwitchingMachine(true);
    try {
      const next = await machines.select(machineId);
      resetSessionView();
      setMachinesState(next);
      link.retryNow?.();
    } catch (err) {
      setSaid(err instanceof Error ? err.message : String(err));
    } finally {
      setSwitchingMachine(false);
    }
  };

  // A project just started is shown at once, before the list of projects has heard of it.
  const justStarted = useRef<string | null>(null);
  useEffect(() => {
    const listed = projects?.map((one) => one.slug) ?? null;
    if (project !== null && listed?.includes(project) && justStarted.current === project) {
      justStarted.current = null;
    }
    const next = projectToShow(listed, project, justStarted.current);
    if (next !== null) {
      setProject(next);
    }
  }, [projects, project]);

  const fold = (panel: Panel) => {
    setFolds((was) => {
      const now = toggled(was, panel);
      keepFolds(now);
      return now;
    });
  };
  const unfold = (panel: Panel) => {
    setFolds((was) => {
      if (!was[panel]) {
        return was;
      }
      const now = toggled(was, panel);
      keepFolds(now);
      return now;
    });
  };

  // The divider, dragged or moved with the arrow keys, sets the board's width; what is kept
  // is the terminals' share of the whole window.
  const boardAt = (pixels: number, save: boolean) => {
    const room = main.current?.getBoundingClientRect().width ?? 0;
    const next = shareFor(boardWithin(pixels, room), room, window.innerWidth);
    setShare(next);
    if (save) {
      keep(SHARE, String(next));
    }
  };
  const boardLeft = () => boardBox.current?.getBoundingClientRect().left ?? 0;
  const grip = {
    onPointerDown: (event: PointerEvent<HTMLDivElement>) => {
      event.preventDefault();
      try {
        // So that the pointer is the divider's while it moves, over the terminals too.
        event.currentTarget.setPointerCapture(event.pointerId);
      } catch {
        // A pointer that cannot be held is followed while it stays over the divider.
      }
      setResizing(true);
    },
    onPointerMove: (event: PointerEvent<HTMLDivElement>) => {
      if (resizing) {
        boardAt(event.clientX - boardLeft(), false);
      }
    },
    onPointerUp: (event: PointerEvent<HTMLDivElement>) => {
      if (resizing) {
        setResizing(false);
        boardAt(event.clientX - boardLeft(), true);
      }
    },
    onPointerCancel: () => setResizing(false),
    onKeyDown: (event: KeyboardEvent<HTMLDivElement>) => {
      const step = event.key === "ArrowLeft" ? -32 : event.key === "ArrowRight" ? 32 : null;
      if (step !== null) {
        event.preventDefault();
        boardAt((boardBox.current?.getBoundingClientRect().width ?? 0) + step, true);
      }
    },
  };

  const current = projects?.find((one) => one.slug === project);
  const focusProject = (slug: string) => document.querySelector<HTMLElement>(`.project[data-slug="${CSS.escape(slug)}"] .project-select`)?.focus();
  // The menu shuts, and the keyboard goes back to its project: at once, or unless the press
  // that shut it put the keyboard somewhere.
  const closeMenu = (back: Back) => {
    const slug = menu?.slug;
    setMenu(null);
    if (!slug) {
      return;
    }
    if (back === "now") {
      focusProject(slug);
    } else {
      setTimeout(() => {
        const focused = document.activeElement;
        if (focused === null || focused === document.body) {
          focusProject(slug);
        }
      });
    }
  };
  const chosen = (action: ProjectAction) => {
    const slug = menu?.slug;
    setMenu(null);
    if (!slug) {
      return;
    }
    if (action === "settings") {
      // The page shows the project first, if the board shows another.
      setProject(slug);
      setOpenTask(null);
    }
    setDialog({ kind: action, slug, fromMenu: true });
  };
  const closeDialog = () => {
    const was = dialog;
    setDialog(null);
    if (was && "fromMenu" in was && was.fromMenu) {
      // After the dialog has gone from the page, the keyboard is the project's again.
      setTimeout(() => focusProject(was.slug));
    }
  };
  const ofDialog = dialog && "slug" in dialog ? projects?.find((one) => one.slug === dialog.slug) : undefined;
  const task: TaskView | undefined = board?.tasks.find((one) => one.id === openTask);
  const shown = (project && shownIn[project]) || [];
  const waiting = board ? waitingForYou(board).unread : 0;

  const showTerminal = (member: string, task: string | null = null) => {
    if (!board) {
      return;
    }
    // The Chief's and the leads' terminals are always in the dock: they are only brought into view.
    const role = board.members.find((one) => one.name === member)?.role;
    const isWorker = role !== undefined && takesTasks(role);
    if (isWorker && !shown.includes(member)) {
      setShownIn((was) => ({ ...was, [board.project.slug]: [...(was[board.project.slug] ?? []), member] }));
    }
    unfold("dock");
    setReveal((was) => ({ member, task, n: (was?.n ?? 0) + 1 }));
  };
  const hideTerminal = (member: string) => {
    if (board) {
      setShownIn((was) => ({ ...was, [board.project.slug]: (was[board.project.slug] ?? []).filter((one) => one !== member) }));
    }
  };
  // Close: the project's terminals are ended and it is paused, until the person resumes it.
  const closeProject = async () => {
    if (!project) {
      return;
    }
    setClosing(true);
    const answer = await ask(link, project, { call: "projectClose" });
    setClosing(false);
    if (!answer.ok) {
      setSaid(answer.why);
    } else if (answer.reply.reply === "projectClosed") {
      setSaid(answer.reply.all_ended ? null : "Closed, and something a terminal started could not be ended: look at that team member's line.");
    }
    refresh();
  };
  const openStack = dialog?.kind === "stack" && board ? dialog.tasks.map((id) => board.tasks.find((one) => one.id === id)).filter((one): one is TaskView => one !== undefined) : [];

  return (
    <div className="shell" data-projects={folds.projects ? "hidden" : "shown"}>
      <header className="command-bar">
        <span className="brand">ConsensFlow</span>
        {machines ? (
          <MachineSwitcher
            activeMachineId={activeMachineId}
            machines={machinesState.machines}
            linkState={state}
            appVersion={machinesState.appVersion}
            stagedUpdate={Boolean(stagedUpdateByMachine[activeMachineId])}
            switching={switchingMachine}
            onSelect={(id) => void selectMachine(id)}
            onAddMachine={() => setDialog({ kind: "addMachine" })}
            onOpenSettings={() => setDialog({ kind: "machineSettings" })}
          />
        ) : null}
        <div className="session-id">
          <h1>{current ? current.name : "No project"}</h1>
          <span className="project-directory">{current?.dir}</span>
        </div>
        {note ? <span className="bar-note">{note}</span> : null}
        <span className="spacer" />
        <button type="button" className="quiet-button" data-waiting={waiting > 0 ? "true" : undefined} disabled={!board} onClick={openInbox}>
          Inbox{waiting > 0 ? ` (${waiting})` : ""}
        </button>
        <button type="button" className="quiet-button" disabled={!board} onClick={() => setDialog({ kind: "new" })}>
          New task
        </button>
        <button type="button" className="quiet-button" disabled={!board || !project} onClick={() => project && setDialog({ kind: "settings", slug: project, fromMenu: false })}>
          Project settings
        </button>
        <button type="button" className="quiet-button" disabled={!board || !project || board.project.paused || closing} title="End this project's terminals and pause it. Resume brings its team back." onClick={closeProject}>
          {closing ? "Closing…" : "Close"}
        </button>
        <button type="button" className="primary-button" disabled={state.kind !== "connected"} onClick={() => setDialog({ kind: "newProject" })}>
          New project
        </button>
      </header>

      {state.kind === "noHost" ? (
        <p className="host-down" role="alert">
          <strong>
            {state.reason === "terminal"
              ? state.terminalCode === "protocolIncompatible"
                ? `Incompatible host on ${activeMachineLabel}.`
                : `Connection to ${activeMachineLabel} needs attention.`
              : "The host is not running."}
          </strong>{" "}
          {state.why}{" "}
          {state.reason === "terminal" ? (
            <>
              {machines ? (
                <button type="button" className="quiet-button" onClick={() => setDialog({ kind: "machineSettings" })}>
                  Machine settings
                </button>
              ) : null}{" "}
              <button type="button" className="quiet-button" onClick={() => link.retryNow?.()}>
                Retry
              </button>
            </>
          ) : (
            "This window asks again by itself."
          )}
        </p>
      ) : state.kind === "connecting" ? (
        <p className="host-down" role="status" data-tone="waiting">
          <strong>Connecting to {isRemote ? activeMachineLabel : "the host"}…</strong>
        </p>
      ) : state.health && state.health.status !== "connected" ? (
        <p className="host-down" role="status" data-tone="waiting">
          <strong>
            {state.health.status === "unreachable"
              ? `${activeMachineLabel} is unreachable.`
              : `Connection to ${activeMachineLabel} is degraded.`}
          </strong>{" "}
          {state.health.status === "unreachable"
            ? "Waiting to reconnect; remote agents continue running."
            : `Missed ${state.health.missedPongs} heartbeat(s).`}
        </p>
      ) : null}

      <nav className="sidebar" aria-label="Projects">
        <div className="panel-head">
          <h2 className="sidebar-title">Projects</h2>
          <FoldButton pressed={!folds.projects} what="projects" to="left" onClick={() => fold("projects")} />
        </div>
        <ul className="projects">
          {projects?.map((one) => (
            <li
              key={one.slug}
              className="project"
              data-slug={one.slug}
              data-current={one.slug === project ? "true" : undefined}
              // Its menu, where the pointer is; the browser's own is kept away.
              onContextMenu={(event) => {
                event.preventDefault();
                setMenu({ slug: one.slug, x: event.clientX, y: event.clientY });
              }}
            >
              <button
                type="button"
                className="project-select"
                title={one.dir}
                aria-current={one.slug === project ? "true" : undefined}
                aria-haspopup="menu"
                onClick={() => {
                  setProject(one.slug);
                  setOpenTask(null);
                  setDialog(null);
                }}
                // And from the keyboard, under the project.
                onKeyDown={(event) => {
                  if (isMenuKey(event)) {
                    event.preventDefault();
                    const box = event.currentTarget.getBoundingClientRect();
                    setMenu({ slug: one.slug, x: box.left, y: box.bottom });
                  }
                }}
              >
                <span className="project-name">{one.name}</span>
                {one.description ? <span className="project-description">{one.description}</span> : null}
              </button>
            </li>
          ))}
          {projects?.length === 0 ? (
            <li className="projects-empty">None yet. Start one with New project.</li>
          ) : null}
          {projectsProblem ? (
            <li>
              <Problem>{projectsProblem}</Problem>
            </li>
          ) : null}
        </ul>
      </nav>

      <main
        className="main"
        ref={main}
        data-board={folds.board ? "hidden" : "shown"}
        data-dock={folds.dock ? "hidden" : "shown"}
        data-resizing={resizing ? "true" : undefined}
        style={share === null ? undefined : ({ "--dock-share": String(share) } as CSSProperties)}
      >
        <section className="board" ref={boardBox} aria-label="Board">
          {boardProblem ? (
            <Problem>{boardProblem}</Problem>
          ) : board ? (
            <BoardPage
              bridge={link}
              board={board}
              actions={{
                shown,
                onShowTerminal: showTerminal,
                onHideTerminal: hideTerminal,
                onOpenTask: (one) => setOpenTask(one.id),
                onOpenStack: (title, tasks) => setDialog({ kind: "stack", title, tasks: tasks.map((one) => one.id) }),
                onInbox: openInbox,
                onChanged: refresh,
              }}
            />
          ) : (
            <p className="board-empty">{project && state.kind === "connected" ? "Reading the board…" : ""}</p>
          )}
        </section>
        <div className="divider">
          <FoldButton pressed={!folds.board} what="board" to="left" onClick={() => fold("board")} />
          <div className="divider-grip" role="separator" aria-orientation="vertical" aria-label="Board width" tabIndex={0} {...grip} />
        </div>
        {board ? (
          <Dock
            key={`${sessionScope}:${board.project.slug}`}
            bridge={link}
            board={board}
            since={since ?? 0}
            hostId={connectedHost?.hostId}
            bootId={connectedHost?.bootId}
            isRemote={isRemote}
            shown={shown}
            reveal={reveal}
            folded={folds.dock}
            onFold={() => fold("dock")}
            onHide={hideTerminal}
            onChanged={refresh}
          />
        ) : (
          <aside className="dock" aria-label="Terminal dock">
            <div className="panel-head dock-head">
              <h2 className="dock-title">Terminals</h2>
              <FoldButton pressed={!folds.dock} what="terminals" to="right" onClick={() => fold("dock")} />
            </div>
            <section className="stage" aria-label="Terminals" />
          </aside>
        )}
        {board && task ? <TaskDrawer key={task.id} bridge={link} board={board} task={task} onShowTerminal={showTerminal} onClose={() => setOpenTask(null)} onChanged={refresh} /> : null}
        {said ? (
          <p className="status" role="status" aria-live="polite">
            {said}
          </p>
        ) : null}
      </main>

      {menu ? <ProjectMenu name={projects?.find((one) => one.slug === menu.slug)?.name ?? menu.slug} at={menu} onChoose={chosen} onClose={closeMenu} /> : null}
      {dialog?.kind === "rename" && ofDialog ? <RenameDialog bridge={link} project={ofDialog} onSaid={setSaid} onClose={closeDialog} /> : null}
      {dialog?.kind === "describe" && ofDialog ? <DescribeDialog bridge={link} project={ofDialog} onSaid={setSaid} onClose={closeDialog} /> : null}
      {dialog?.kind === "settings" && board && board.project.slug === dialog.slug ? <ProjectSettingsDialog bridge={link} board={board} onChanged={refresh} onClose={closeDialog} /> : null}
      {dialog?.kind === "newProject" ? (
        <NewProjectDialog
          bridge={link}
          chooseFolder={isRemote ? undefined : chooseFolder}
          host={connectedHost}
          isRemote={isRemote}
          hostLabel={activeMachineLabel}
          onStarted={(started, words) => {
            justStarted.current = started.slug;
            setProject(started.slug);
            setOpenTask(null);
            setSaid(words);
          }}
          onClose={closeDialog}
        />
      ) : null}
      {machines && dialog?.kind === "addMachine" ? (
        <AddMachineDialog
          machines={machines}
          onAdded={(profile, switchNow) => {
            void refreshMachines().then(() => {
              if (switchNow) {
                void selectMachine(profile.id);
              }
            });
          }}
          onClose={closeDialog}
        />
      ) : null}
      {machines && dialog?.kind === "machineSettings" ? (
        <MachineSettingsDialog
          bridge={link}
          machines={machines}
          activeMachineId={activeMachineId}
          profile={activeProfile}
          linkState={state}
          appVersion={machinesState.appVersion}
          hasActiveAgents={Boolean(board?.members.some((m) => m.running))}
          onUpdated={(words, stagedOnly) => {
            setSaid(words);
            if (stagedOnly !== undefined) {
              setStagedUpdateByMachine((prev) => ({ ...prev, [activeMachineId]: stagedOnly }));
            }
            void refreshMachines();
            if (stagedOnly === false) {
              link.retryNow?.();
            }
          }}
          onRemoved={() => {
            resetSessionView();
            void refreshMachines().then(() => {
              link.retryNow?.();
            });
          }}
          onClose={closeDialog}
        />
      ) : null}

      {inboxShown ? <InboxDialog bridge={link} shown={inboxShown} onClose={() => inboxRead.current?.shut()} onChanged={refresh} /> : null}
      {board && dialog?.kind === "new" ? <NewTaskDialog bridge={link} board={board} onClose={() => setDialog(null)} onChanged={refresh} /> : null}
      {board && dialog?.kind === "stack" ? (
        <StackDialog
          title={dialog.title}
          tasks={openStack}
          onOpen={(one) => {
            setDialog(null);
            setOpenTask(one.id);
          }}
          onClose={() => setDialog(null)}
        />
      ) : null}
    </div>
  );
}
