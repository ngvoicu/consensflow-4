import {
  type CSSProperties,
  Fragment,
  type KeyboardEvent,
  type PointerEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { MemberView } from "../bindings/MemberView";
import type { TaskView } from "../bindings/TaskView";
import { ask } from "../host/board";
import type { Link } from "../host/link";
import type { MachinesApi, MachinesState } from "../host/machines";
import { PROTOCOL_VERSION } from "../host/protocol";
import {
  dismissVersion,
  FIRST_QUIET_CHECK_MS,
  nextQuietDelay,
  updateBadge,
  updateBadgeLabel,
  type UpdateSnapshot,
  type UpdatesApi,
} from "../host/updates";
import { InboxRead, type InboxShown } from "../state/inboxRead";
import { BoardPage } from "./Board";
import { ChiefColumn } from "./ChiefColumn";
import { InboxDialog, StackDialog } from "./Dialogs";
import { AddMachineDialog } from "./dialogs/AddMachineDialog";
import { ImportCf3Dialog } from "./dialogs/ImportCf3Dialog";
import { MachineSettingsDialog } from "./dialogs/MachineSettingsDialog";
import { UpdatesDialog } from "./dialogs/UpdatesDialog";
import { useBoard, useLinkState, useProjects } from "./hooks";
import { waitingForYou } from "./lanes";
import {
  DIVIDER,
  dragAdjacentShares,
  type Folds,
  keepFolds,
  keepShares,
  keptFolds,
  keptShares,
  type Panel,
  presentColumns,
  resolveColumns,
  type ResolvedColumn,
  shareStorageKey,
  toggled,
  type WorkspaceColumn,
} from "./layout";
import { LeadsColumn } from "./LeadsColumn";
import { MachineSwitcher } from "./MachineSwitcher";
import { FoldButton, Problem } from "./parts";
import { DescribeDialog, NewProjectDialog, ProjectSettingsDialog, RemoveProjectDialog, RenameDialog, SpecsDialog, SpecsSettingsDialog } from "./ProjectDialogs";
import { isMenuKey, projectToShow, takesTasks } from "./projectForms";
import { type Back, type ProjectAction, ProjectMenu } from "./ProjectMenu";
import { TaskDrawer } from "./TaskDrawer";
import { cardAsked, cardsOf } from "./TerminalCard";
import { showsUpdatesBanners, UpdatesBanner } from "./UpdatesBanner";
import { WorkersColumn } from "./WorkersColumn";

/**
 * The window: projects sidebar on the left and a 2/3/4-column resizable, collapsible workspace:
 *   [Board (always)] | [Leads (when >= 1)] | [Chief (when staffed)] | [Workers (when shown)]
 * Columns collapse via CSS `display: none` so mounted terminals never unmount or replay (`#17`).
 */
export function App({
  link,
  note,
  chooseFolder,
  machines,
  updates,
}: {
  link: Link;
  note?: string;
  chooseFolder?: () => Promise<string | null>;
  machines?: MachinesApi;
  /** The desktop shell's own updater; absent in a browser and in tests. */
  updates?: UpdatesApi | undefined;
}) {
  const state = useLinkState(link);
  const [machinesState, setMachinesState] = useState<MachinesState>({
    activeMachineId: "local",
    connectionGen: 1,
    appVersion: "",
    minProtocol: PROTOCOL_VERSION,
    maxProtocol: PROTOCOL_VERSION,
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
  // Shown worker terminals per project: persists across project switching.
  const [shownIn, setShownIn] = useState<Record<string, string[]>>({});
  const [reveal, setReveal] = useState<{ member: string; task: string | null; n: number } | null>(null);
  const [lit, setLit] = useState<string | null>(null);
  const [openTask, setOpenTask] = useState<string | null>(null);
  const [dialog, setDialog] = useState<
    | { kind: "stack"; title: string; tasks: string[] }
    | { kind: "newProject" }
    | { kind: "importCf3" }
    | { kind: "specs" }
    | { kind: "specsSettings" }
    | { kind: "addMachine" }
    | { kind: "machineSettings" }
    | { kind: "updates" }
    | { kind: "rename" | "describe" | "settings" | "remove"; slug: string; fromMenu: boolean }
    | null
  >(null);
  const [menu, setMenu] = useState<{ slug: string; x: number; y: number } | null>(null);
  const [said, setSaid] = useState<string | null>(null);
  useEffect(() => {
    if (said === null) {
      return;
    }
    const timer = window.setTimeout(() => setSaid(null), 6000);
    return () => window.clearTimeout(timer);
  }, [said]);
  const [updateSnapshot, setUpdateSnapshot] = useState<UpdateSnapshot | null>(null);
  // The version whose banner was dismissed here, for when session storage cannot keep it.
  const [dismissedUpdate, setDismissedUpdate] = useState<string | null>(null);
  useEffect(() => {
    if (!updates) {
      return;
    }
    let live = true;
    const offChanged = updates.onChanged((next) => setUpdateSnapshot(next));
    const offOpen = updates.onOpenDialog(() => setDialog({ kind: "updates" }));
    const offResume = updates.onResumeNotice((notice) => setSaid(notice.text));
    updates
      .snapshot()
      // An event that came first is as new as this answer, or newer.
      .then((first) => live && setUpdateSnapshot((was) => was ?? first))
      .catch(() => undefined);
    updates
      .takeResumeNotice()
      .then((notice) => {
        if (live && notice) {
          setSaid(notice.text);
        }
      })
      .catch(() => undefined);
    return () => {
      live = false;
      offChanged();
      offOpen();
      offResume();
    };
  }, [updates]);
  // Quiet checks: 10 s after the window starts, then about every 6 h (±10%), never before the
  // feed's backoff ends. The shell skips any that would be pointless (a download running...).
  const quietPolling =
    updateSnapshot !== null &&
    updateSnapshot.pollingEnabled &&
    updateSnapshot.autoPoll !== false &&
    !updateSnapshot.swapped;
  const backoffUntil = useRef<number | null>(null);
  backoffUntil.current = updateSnapshot?.backoffUntilMs ?? null;
  const firstQuietCheckDone = useRef(false);
  useEffect(() => {
    if (!updates || !quietPolling) {
      return;
    }
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const schedule = (delay: number) => {
      timer = setTimeout(() => {
        firstQuietCheckDone.current = true;
        let pending: Promise<unknown>;
        try {
          pending = updates.check(false).then((next) => {
            if (!stopped) {
              setUpdateSnapshot(next);
              backoffUntil.current = next.backoffUntilMs;
            }
          });
        } catch {
          pending = Promise.resolve();
        }
        void pending
          .catch(() => undefined)
          .then(() => {
            if (!stopped) {
              schedule(nextQuietDelay(Date.now(), backoffUntil.current));
            }
          });
      }, delay);
    };
    schedule(firstQuietCheckDone.current ? nextQuietDelay(Date.now(), backoffUntil.current) : FIRST_QUIET_CHECK_MS);
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [updates, quietPolling]);
  const updateDot = updates ? updateBadge(updateSnapshot) : null;
  const showBanners = Boolean(updates && updateSnapshot && showsUpdatesBanners(updateSnapshot, dismissedUpdate));
  const hostLine = state.kind === "noHost" || state.kind === "connecting" || Boolean(state.health && state.health.status !== "connected");
  const [closing, setClosing] = useState(false);
  const [sidebarBusy, setSidebarBusy] = useState<string | null>(null);
  const [folds, setFolds] = useState<Folds>(keptFolds);
  const [focusedColumn, setFocusedColumn] = useState<WorkspaceColumn | null>("board");
  const [sharesByKey, setSharesByKey] = useState<Record<string, Record<WorkspaceColumn, number>>>({});
  const [roomWidth, setRoomWidth] = useState<number>(() =>
    typeof window !== "undefined" && window.innerWidth > 0 ? Math.max(960, window.innerWidth - 224) : 1280,
  );
  const [resizing, setResizing] = useState(false);
  const dragRef = useRef<{
    leftId: WorkspaceColumn;
    rightId: WorkspaceColumn;
    startX: number;
    startResolved: ResolvedColumn[];
  } | null>(null);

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

  useEffect(() => {
    const el = main.current;
    if (!el) return;
    const measure = () => {
      const w = Math.round(el.getBoundingClientRect().width);
      if (w > 0) {
        setRoomWidth(w);
      }
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const obs = new ResizeObserver(measure);
    obs.observe(el);
    return () => obs.disconnect();
  }, []);

  const refreshMachines = useCallback(async () => {
    if (!machines) return;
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
    if (!machines) return;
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

  const chief = useMemo(() => board?.members.find((m) => m.role === "chief") ?? null, [board]);
  const leads = useMemo(
    () => [
      ...(board?.members.filter((m) => m.role === "lead") ?? []),
      ...(board?.members.filter((m) => m.role === "counsel") ?? []),
    ],
    [board],
  );
  const shown = (project && shownIn[project]) || [];
  const shownWorkers = useMemo<MemberView[]>(
    () =>
      board
        ? shown
            .map((name) => board.members.find((m) => m.name === name && takesTasks(m.role)))
            .filter((m): m is MemberView => m !== undefined)
        : [],
    [board, shown],
  );

  const present = useMemo(
    () =>
      presentColumns({
        hasLeads: leads.length > 0,
        hasChief: chief !== null,
        hasShownWorkers: shownWorkers.length > 0,
      }),
    [leads.length, chief, shownWorkers.length],
  );
  const presentKey = shareStorageKey(present);
  const activeShares = sharesByKey[presentKey] ?? keptShares(present);
  const resolved = useMemo(
    () => resolveColumns(present, folds, activeShares, roomWidth, focusedColumn),
    [present, folds, activeShares, roomWidth, focusedColumn],
  );

  const gridTemplateColumns = useMemo(() => {
    if (resolved.length === 0) return "minmax(0, 1fr)";
    const expandedCount = resolved.filter((c) => !c.collapsed).length;
    return resolved
      .map((col, idx) => {
        const track = col.collapsed
          ? `${col.widthPx}px`
          : expandedCount === 1
            ? "minmax(0, 1fr)"
            : `minmax(${col.minPx}px, ${col.widthPx}fr)`;
        return idx === 0 ? track : `${DIVIDER}px ${track}`;
      })
      .join(" ");
  }, [resolved]);

  const foldPanel = (panel: Panel) => {
    setFolds((was) => {
      const now = toggled(was, panel, present);
      keepFolds(now);
      return now;
    });
  };

  const toggleWorkspaceColumn = (col: ResolvedColumn) => {
    if (col.autoRailed && !col.userCollapsed) {
      // Expanding an auto-railed column focuses it without persisting a derived fold.
      setFocusedColumn(col.id);
      return;
    }
    const expanding = col.collapsed;
    foldPanel(col.id);
    if (expanding) {
      setFocusedColumn(col.id);
    }
  };

  const unfoldColumn = (colId: WorkspaceColumn) => {
    setFocusedColumn(colId);
    setFolds((was) => {
      if (!was[colId]) return was;
      const now = { ...was, [colId]: false };
      keepFolds(now);
      return now;
    });
  };

  const dividerHandlers = (dividerIndex: number) => {
    // Find nearest expanded column on each side of this divider.
    const leftExpanded = [...resolved.slice(0, dividerIndex)].reverse().find((c) => !c.collapsed);
    const rightExpanded = resolved.slice(dividerIndex).find((c) => !c.collapsed);
    const disabled = !leftExpanded || !rightExpanded;
    return {
      disabled,
      leftId: leftExpanded?.id,
      rightId: rightExpanded?.id,
      onPointerDown: (event: PointerEvent<HTMLDivElement>) => {
        if (disabled || !leftExpanded || !rightExpanded) return;
        event.preventDefault();
        try {
          event.currentTarget.setPointerCapture(event.pointerId);
        } catch {
          // Fallback without pointer capture.
        }
        dragRef.current = {
          leftId: leftExpanded.id,
          rightId: rightExpanded.id,
          startX: event.clientX,
          startResolved: resolved,
        };
        setResizing(true);
      },
      onPointerMove: (event: PointerEvent<HTMLDivElement>) => {
        const drag = dragRef.current;
        if (!drag) return;
        const next = dragAdjacentShares(drag.startResolved, drag.leftId, drag.rightId, event.clientX - drag.startX);
        setSharesByKey((prev) => ({ ...prev, [presentKey]: next }));
      },
      onPointerUp: (event: PointerEvent<HTMLDivElement>) => {
        const drag = dragRef.current;
        if (!drag) return;
        dragRef.current = null;
        setResizing(false);
        const next = dragAdjacentShares(drag.startResolved, drag.leftId, drag.rightId, event.clientX - drag.startX);
        setSharesByKey((prev) => ({ ...prev, [presentKey]: next }));
        keepShares(present, next);
      },
      onPointerCancel: () => {
        dragRef.current = null;
        setResizing(false);
      },
      onKeyDown: (event: KeyboardEvent<HTMLDivElement>) => {
        if (disabled || !leftExpanded || !rightExpanded) return;
        const step = event.key === "ArrowLeft" ? -32 : event.key === "ArrowRight" ? 32 : null;
        if (step === null) return;
        event.preventDefault();
        const next = dragAdjacentShares(resolved, leftExpanded.id, rightExpanded.id, step);
        setSharesByKey((prev) => ({ ...prev, [presentKey]: next }));
        keepShares(present, next);
      },
    };
  };

  const current = projects?.find((one) => one.slug === project);
  const focusProject = (slug: string) =>
    document.querySelector<HTMLElement>(`.project[data-slug="${CSS.escape(slug)}"] .project-select`)?.focus();
  const closeMenu = (back: Back) => {
    const slug = menu?.slug;
    setMenu(null);
    if (!slug) return;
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
    if (!slug) return;
    if (action === "settings") {
      setProject(slug);
      setOpenTask(null);
    }
    setDialog({ kind: action, slug, fromMenu: true });
  };
  const closeDialog = () => {
    const was = dialog;
    setDialog(null);
    if (was && "fromMenu" in was && was.fromMenu) {
      setTimeout(() => focusProject(was.slug));
    }
  };
  const ofDialog = dialog && "slug" in dialog ? projects?.find((one) => one.slug === dialog.slug) : undefined;
  const task: TaskView | undefined = board?.tasks.find((one) => one.id === openTask);
  const waiting = board ? waitingForYou(board).unread + waitingForYou(board).pendingApprovals.length : 0;

  const showTerminal = (member: string, taskId: string | null = null) => {
    if (!board) return;
    const found = board.members.find((one) => one.name === member);
    const role = found?.role;
    if (role === "chief") {
      unfoldColumn("chief");
      setLit(member);
    } else if (role === "lead" || role === "counsel") {
      unfoldColumn("leads");
      setLit(member);
    } else if (role !== undefined && takesTasks(role)) {
      if (!shown.includes(member)) {
        setShownIn((was) => ({ ...was, [board.project.slug]: [...(was[board.project.slug] ?? []), member] }));
      }
      unfoldColumn("workers");
      const nextCards = cardsOf(found ? [found] : []);
      setLit(cardAsked(nextCards, member, taskId));
    }
    setReveal((was) => ({ member, task: taskId, n: (was?.n ?? 0) + 1 }));
  };

  const hideTerminal = (member: string) => {
    if (board) {
      setShownIn((was) => ({
        ...was,
        [board.project.slug]: (was[board.project.slug] ?? []).filter((one) => one !== member),
      }));
    }
  };

  const closeProjectFor = async (slug: string) => {
    setClosing(slug === project);
    setSidebarBusy(slug);
    const answer = await ask(link, slug, { call: "projectClose" });
    setClosing(false);
    setSidebarBusy(null);
    if (!answer.ok) {
      setSaid(answer.why);
    } else if (answer.reply.reply === "projectClosed") {
      setSaid(
        answer.reply.all_ended
          ? null
          : "Closed, and something a terminal started could not be ended: look at that team member's line.",
      );
    }
    refresh();
  };
  const resumeProjectFor = async (slug: string) => {
    setSidebarBusy(slug);
    const answer = await ask(link, slug, { call: "projectResume" });
    setSidebarBusy(null);
    if (!answer.ok) {
      setSaid(answer.why);
    } else if (answer.reply.reply === "projectResumed" && answer.reply.not_started.length > 0) {
      setSaid(`Not started: ${answer.reply.not_started.map((one) => `@${one.member} (${one.why})`).join("; ")}`);
    }
    refresh();
  };
  const closeProject = () => {
    if (project) {
      void closeProjectFor(project);
    }
  };
  const openStack =
    dialog?.kind === "stack" && board
      ? dialog.tasks
          .map((id) => board.tasks.find((one) => one.id === id))
          .filter((one): one is TaskView => one !== undefined)
      : [];

  const boardCol = resolved.find((c) => c.id === "board");

  return (
    <div className="shell" data-projects={folds.projects ? "hidden" : "shown"}>
      <header className="command-bar">
        <span className="brand">
          <svg className="brand-mark" viewBox="0 0 32 32" width="18" height="18" aria-hidden="true">
            <defs>
              <linearGradient id="cf4BrandL" x1="2" y1="16" x2="15" y2="16" gradientUnits="userSpaceOnUse">
                <stop offset="0%" stopColor="#6EE7C8" />
                <stop offset="100%" stopColor="#0F766E" />
              </linearGradient>
              <linearGradient id="cf4BrandR" x1="17" y1="16" x2="30" y2="16" gradientUnits="userSpaceOnUse">
                <stop offset="0%" stopColor="#38BDF8" />
                <stop offset="100%" stopColor="#6366F1" />
              </linearGradient>
            </defs>
            <g fill="url(#cf4BrandL)">
              <path d="M5 7C9 8 11 13 15 15.2V16C11 14 8 10 3.5 9.5Z" />
              <path d="M2.6 12C7.5 12.2 10.5 14.5 15 15.6V16.4C10.5 15.5 7.5 14.4 2.2 14.8Z" />
              <path d="M2.2 17.2C7.5 17.6 10.5 16.5 15 15.6V16.4C10.5 17.5 7.5 19.8 2.6 20Z" />
              <path d="M3.5 22.5C8 22 11 18 15 16V16.8C11 19 9 24 5 25Z" />
            </g>
            <g fill="url(#cf4BrandR)">
              <path d="M27 7C23 8 21 13 17 15.2V16C21 14 24 10 28.5 9.5Z" />
              <path d="M29.4 12C24.5 12.2 21.5 14.5 17 15.6V16.4C21.5 15.5 24.5 14.4 29.8 14.8Z" />
              <path d="M29.8 17.2C24.5 17.6 21.5 16.5 17 15.6V16.4C21.5 17.5 24.5 19.8 29.4 20Z" />
              <path d="M28.5 22.5C24 22 21 18 17 16V16.8C21 19 23 24 27 25Z" />
            </g>
            <circle cx="16" cy="16" r="2.7" fill="#FFFFFF" />
          </svg>
          ConsensFlow
        </span>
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
            {...(updates ? { onOpenUpdates: () => setDialog({ kind: "updates" }), updateBadge: updateDot } : {})}
          />
        ) : null}
        <div className="session-id">
          <h1>{current ? current.name : "No project"}</h1>
          <span className="project-directory">{current?.dir}</span>
        </div>
        {note ? <span className="bar-note">{note}</span> : null}
        <span className="spacer" />
        {updates ? (
          <button
            type="button"
            className="quiet-button updates-button"
            data-update-state={updateDot ?? undefined}
            aria-label={updateDot ? `Updates (${updateBadgeLabel(updateDot)})` : "Updates"}
            title={updateDot ? `Updates: ${updateBadgeLabel(updateDot)}` : "Updates"}
            onClick={() => setDialog({ kind: "updates" })}
          >
            Updates
            {updateDot ? <span className="updates-dot" data-update-state={updateDot} aria-hidden="true" /> : null}
          </button>
        ) : null}
        <button type="button" className="quiet-button" data-waiting={waiting > 0 ? "true" : undefined} disabled={!board} onClick={openInbox}>
          Inbox{waiting > 0 ? ` (${waiting})` : ""}
        </button>
        <button type="button" className="quiet-button" disabled={!board} onClick={() => setDialog({ kind: "specs" })}>
          Specs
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

      {hostLine || showBanners ? (
        <div className="shell-banners">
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
          {updates && updateSnapshot && showBanners ? (
            <UpdatesBanner
              updates={updates}
              snapshot={updateSnapshot}
              dismissed={dismissedUpdate}
              onDismiss={(version) => {
                dismissVersion(version);
                setDismissedUpdate(version);
              }}
              onOpenDialog={() => setDialog({ kind: "updates" })}
            />
          ) : null}
        </div>
      ) : null}

      <nav className="sidebar" aria-label="Projects">
        <div className="panel-head">
          <h2 className="sidebar-title">Projects</h2>
          <FoldButton pressed={!folds.projects} what="projects" to="left" onClick={() => foldPanel("projects")} />
        </div>
        {folds.projects ? (
          <button
            type="button"
            className="col-rail-label"
            onClick={() => foldPanel("projects")}
            title="Expand Projects"
          >
            Projects
          </button>
        ) : null}
        <ul className="projects">
          {projects?.map((one) => (
            <li
              key={one.slug}
              className="project"
              data-slug={one.slug}
              data-current={one.slug === project ? "true" : undefined}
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
              <div className="project-tools">
                {one.paused ? (
                  <>
                    <button
                      type="button"
                      className="quiet-button"
                      aria-label={`Delete ${one.name}`}
                      disabled={sidebarBusy === one.slug}
                      onClick={() => setDialog({ kind: "remove", slug: one.slug, fromMenu: false })}
                    >
                      Delete
                    </button>
                    <button
                      type="button"
                      className="quiet-button"
                      aria-label={`Resume ${one.name}`}
                      disabled={sidebarBusy === one.slug}
                      onClick={() => void resumeProjectFor(one.slug)}
                    >
                      {sidebarBusy === one.slug ? "Resuming…" : "Resume"}
                    </button>
                  </>
                ) : (
                  <button
                    type="button"
                    className="quiet-button"
                    aria-label={`Close ${one.name}`}
                    disabled={sidebarBusy === one.slug}
                    onClick={() => void closeProjectFor(one.slug)}
                  >
                    {sidebarBusy === one.slug ? "Closing…" : "Close"}
                  </button>
                )}
              </div>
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
        {state.kind === "connected" && connectedHost?.capabilities.includes("cf3-import") ? (
          <div className="sidebar-footer">
            <button type="button" className="quiet-button sidebar-import-btn" onClick={() => setDialog({ kind: "importCf3" })}>
              Import from CF3…
            </button>
          </div>
        ) : null}
      </nav>

      <main
        className="main"
        ref={main}
        data-resizing={resizing ? "true" : undefined}
        style={{ gridTemplateColumns } as CSSProperties}
      >
        {resolved.map((col, idx) => {
          const divider = idx > 0 ? dividerHandlers(idx) : null;
          return (
            <Fragment key={col.id}>
              {divider ? (
                <div
                  className="col-divider"
                  data-disabled={divider.disabled ? "true" : undefined}
                  role="separator"
                  aria-orientation="vertical"
                  aria-label={`Resize ${divider.leftId ?? "left"} and ${divider.rightId ?? "right"}`}
                  tabIndex={divider.disabled ? -1 : 0}
                  onPointerDown={divider.onPointerDown}
                  onPointerMove={divider.onPointerMove}
                  onPointerUp={divider.onPointerUp}
                  onPointerCancel={divider.onPointerCancel}
                  onKeyDown={divider.onKeyDown}
                />
              ) : null}
              {col.id === "leads" && board ? (
                <LeadsColumn
                  key={`${sessionScope}:${board.project.slug}:leads`}
                  bridge={link}
                  project={board.project.slug}
                  paused={board.project.paused}
                  leads={leads}
                  since={since ?? 0}
                  hostId={connectedHost?.hostId}
                  bootId={connectedHost?.bootId}
                  isRemote={isRemote}
                  lit={lit}
                  collapsed={col.collapsed}
                  autoRailed={col.autoRailed}
                  reveal={reveal}
                  onToggle={() => toggleWorkspaceColumn(col)}
                  onFocusColumn={() => setFocusedColumn("leads")}
                  onLit={setLit}
                  onChanged={refresh}
                />
              ) : col.id === "chief" && board && chief ? (
                <ChiefColumn
                  key={`${sessionScope}:${board.project.slug}:chief`}
                  bridge={link}
                  project={board.project.slug}
                  paused={board.project.paused}
                  chief={chief}
                  since={since ?? 0}
                  hostId={connectedHost?.hostId}
                  bootId={connectedHost?.bootId}
                  isRemote={isRemote}
                  lit={lit === chief.name}
                  collapsed={col.collapsed}
                  autoRailed={col.autoRailed}
                  reveal={reveal}
                  onToggle={() => toggleWorkspaceColumn(col)}
                  onFocusColumn={() => setFocusedColumn("chief")}
                  onLit={() => setLit(chief.name)}
                  onChanged={refresh}
                />
              ) : col.id === "board" ? (
                <section
                  key="board"
                  className="workspace-col board-col"
                  data-column="board"
                  data-collapsed={boardCol?.collapsed ? "true" : undefined}
                  data-autorailed={boardCol?.autoRailed ? "true" : undefined}
                  aria-label="Board"
                  onFocusCapture={() => setFocusedColumn("board")}
                >
                  <div className="panel-head col-head">
                    <h2 className="col-title">Board</h2>
                    {present.length > 1 && boardCol ? (
                      <FoldButton pressed={!boardCol.collapsed} what="board" to="left" onClick={() => toggleWorkspaceColumn(boardCol)} />
                    ) : null}
                  </div>
                  {boardCol?.collapsed ? (
                    <button type="button" className="col-rail-label" onClick={() => toggleWorkspaceColumn(boardCol)} title="Expand Board">
                      Board
                    </button>
                  ) : null}
                  <div className="col-body board" tabIndex={0} role="region" aria-label="Task board">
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
                          onSaid: setSaid,
                        }}
                      />
                    ) : (
                      <p className="board-empty">{project && state.kind === "connected" ? "Reading the board…" : ""}</p>
                    )}
                  </div>
                </section>
              ) : col.id === "workers" && board ? (
                <WorkersColumn
                  key={`${sessionScope}:${board.project.slug}:workers`}
                  bridge={link}
                  board={board}
                  workers={shownWorkers}
                  since={since ?? 0}
                  hostId={connectedHost?.hostId}
                  bootId={connectedHost?.bootId}
                  isRemote={isRemote}
                  lit={lit}
                  collapsed={col.collapsed}
                  autoRailed={col.autoRailed}
                  reveal={reveal}
                  onToggle={() => toggleWorkspaceColumn(col)}
                  onFocusColumn={() => setFocusedColumn("workers")}
                  onLit={setLit}
                  onHide={hideTerminal}
                  onChanged={refresh}
                />
              ) : null}
            </Fragment>
          );
        })}

        {board && task ? (
          <TaskDrawer key={task.id} bridge={link} board={board} task={task} onShowTerminal={showTerminal} onSaid={setSaid} onClose={() => setOpenTask(null)} onChanged={refresh} />
        ) : null}
        {said ? (
          <div className="status" role="status" aria-live="polite">
            <span className="status-text">{said}</span>
            <button type="button" className="status-dismiss" aria-label="Dismiss status message" onClick={() => setSaid(null)}>
              ×
            </button>
          </div>
        ) : null}
      </main>

      {menu ? <ProjectMenu name={projects?.find((one) => one.slug === menu.slug)?.name ?? menu.slug} at={menu} onChoose={chosen} onClose={closeMenu} /> : null}
      {dialog?.kind === "rename" && ofDialog ? <RenameDialog bridge={link} project={ofDialog} onSaid={setSaid} onClose={closeDialog} /> : null}
      {dialog?.kind === "describe" && ofDialog ? <DescribeDialog bridge={link} project={ofDialog} onSaid={setSaid} onClose={closeDialog} /> : null}
      {dialog?.kind === "settings" && board && board.project.slug === dialog.slug ? (
        <ProjectSettingsDialog
          bridge={link}
          board={board}
          onChanged={refresh}
          onRemove={() => setDialog({ kind: "remove", slug: board.project.slug, fromMenu: false })}
          onOpenSpecsDefaults={() => setDialog({ kind: "specsSettings" })}
          onRenamed={(from, to) => {
            const slug = board.project.slug;
            setShownIn((was) => {
              const list = was[slug];
              if (!list || !list.includes(from)) return was;
              return { ...was, [slug]: list.map((item) => (item === from ? to : item)) };
            });
          }}
          onClose={closeDialog}
        />
      ) : null}
      {dialog?.kind === "remove" && ofDialog ? (
        <RemoveProjectDialog
          bridge={link}
          project={ofDialog}
          onRemoved={(words) => {
            const removedSlug = ofDialog.slug;
            setShownIn((was) => {
              if (!(removedSlug in was)) return was;
              const next = { ...was };
              delete next[removedSlug];
              return next;
            });
            if (project === removedSlug) {
              setProject(null);
              setOpenTask(null);
            }
            setSaid(words);
            refresh();
          }}
          onClose={closeDialog}
        />
      ) : null}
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
      {dialog?.kind === "importCf3" ? (
        <ImportCf3Dialog
          bridge={link}
          onImported={(imported, words) => {
            setSaid(words);
            const first = imported[0];
            if (first && !project) {
              setProject(first.slug);
            }
            refresh();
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
          onPauseReconnect={() => link.pauseReconnect?.()}
          onResumeReconnect={() => link.resumeReconnect?.()}
          onClose={closeDialog}
        />
      ) : null}
      {updates && dialog?.kind === "updates" ? (
        <UpdatesDialog updates={updates} snapshot={updateSnapshot} link={link} onSnapshot={setUpdateSnapshot} onClose={closeDialog} />
      ) : null}

      {inboxShown ? (
        <InboxDialog
          bridge={link}
          shown={inboxShown}
          pendingApprovals={board?.pendingApprovals ?? []}
          onSaid={setSaid}
          onClose={() => inboxRead.current?.shut()}
          onChanged={refresh}
        />
      ) : null}
      {board && dialog?.kind === "specs" ? (
        <SpecsDialog
          bridge={link}
          projectSlug={board.project.slug}
          projectName={board.project.name}
          onOpenProjectSettings={() => setDialog({ kind: "settings", slug: board.project.slug, fromMenu: false })}
          onOpenSpecsSettings={() => setDialog({ kind: "specsSettings" })}
          onClose={() => setDialog(null)}
        />
      ) : null}
      {dialog?.kind === "specsSettings" ? (
        <SpecsSettingsDialog
          bridge={link}
          onSaid={setSaid}
          onClose={() => {
            setDialog(null);
            refresh();
          }}
        />
      ) : null}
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
