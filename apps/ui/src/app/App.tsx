import { type CSSProperties, Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { flushSync } from "react-dom";
import type { BrowserAuthSessionView } from "../bindings/BrowserAuthSessionView";
import type { BrowserLoginRequestView } from "../bindings/BrowserLoginRequestView";
import type { CapabilityMode } from "../bindings/CapabilityMode";
import type { DesktopLeaseSnapshot } from "../bindings/DesktopLeaseSnapshot";
import type { MemberView } from "../bindings/MemberView";
import type { ProjectView } from "../bindings/ProjectView";
import type { TaskView } from "../bindings/TaskView";
import type { Link, LinkState } from "../host/link";
import type { MachinesApi, MachinesState } from "../host/machines";
import type { NoticesApi, NoticesSnapshot } from "../host/notices";
import { PROTOCOL_VERSION } from "../host/protocol";
import { insideTheShell, noticesApi } from "../host/tauriShell";
import {
  dismissVersion,
  errorText,
  FIRST_QUIET_CHECK_MS,
  nextQuietDelay,
  updateBadge,
  type UpdateSnapshot,
  type UpdatesApi,
} from "../host/updates";
import { InboxRead, type InboxShown } from "../state/inboxRead";
import { BoardPage, BoardRailAttention, BoardRailLinks, useApprovalReviews } from "./Board";
import { BrowserViewerModal, newerBrowserAuth } from "./browser";
import { ChiefColumn } from "./ChiefColumn";
import { CONSENSUS_SEARCH_CAPABILITY } from "./consensus";
import { BoardRailReports } from "./Cooldowns";
import {
  ComputerUseControl,
  ComputerUseWarnings,
  departDesktop,
  type DesktopLeaseTold,
  desktopLeaseTold,
  desktopReached,
  type PriorTargetWarning,
  useComputerUse,
} from "./desktop";
import { InboxDialog, StackDialog } from "./Dialogs";
import { AddMachineDialog } from "./dialogs/AddMachineDialog";
import { MachineSettingsDialog } from "./dialogs/MachineSettingsDialog";
import { StartupNoticesDialog } from "./dialogs/StartupNoticesDialog";
import { UpdatesDialog } from "./dialogs/UpdatesDialog";
import { useBoard, useLatchedConnection, useLinkState, useProjects } from "./hooks";
import { InboxBanner, inboxItemsOf } from "./InboxBanner";
import { waitingForYou } from "./lanes";
import { foldsTo, keepFoldedParents, keptFoldedParents, peekPlacement } from "./layout";
import { CounselColumn } from "./CounselColumn";
import { MachineSwitcher } from "./MachineSwitcher";
import { type NoticeActionHandler, NoticesBanner } from "./NoticesBanner";
import { FoldButton, Icon, ICONS, Problem } from "./parts";
import {
  AppSettingsDialog,
  DescribeDialog,
  NewProjectDialog,
  ProjectMemoryDialog,
  ProjectSettingsDialog,
  RemoveProjectDialog,
  RenameDialog,
  RoutinesDialog,
  type SettingsSection,
  SpecsDialog,
  TeamInboxDialog,
  ThreadDialog,
  type ThreadMode,
} from "./ProjectDialogs";
import { ROUTINE_ON_DEMAND_CAPABILITY, ROUTINES_CAPABILITY } from "./routines";
import { PROJECT_ACTS, type ProjectAct, runParentAct, useProjectActs } from "./projectActs";
import {
  CONTINUE_SESSION_ID_CAPABILITY,
  groupOfParent,
  hasSiblingThreads,
  nextProjectAfterArchive,
  parentPeersInFolder,
  type ParentProject,
  parentsOf,
  PROJECT_THREADS_CAPABILITY,
  type ProjectGroups,
  projectGroup,
  projectSaid,
  projectsNamed,
  projectTitle,
  projectToShow,
  takesTasks,
  threadName,
} from "./projectForms";
import { type Back, type ProjectAction, ProjectMenu, type ProjectMenuItem } from "./ProjectMenu";
import { ProjectsSidebar } from "./ProjectsSidebar";
import { QuotaRail } from "./QuotaRail";
import type { RecoveryContext } from "./RecoveryActions";
import { TaskDrawer } from "./TaskDrawer";
import { cardAsked, cardsOf } from "./TerminalCard";
import { TerminalsColumn } from "./TerminalsColumn";
import { QUOTA_THRESHOLDS_CAPABILITY, useQuotaStatus } from "./useQuotaStatus";
import { inUse, useRailPeek } from "./useRailPeek";
import { useWorkspaceLayout } from "./useWorkspaceLayout";
import { showsUpdateBanner, UpdatesBanner } from "./UpdatesBanner";

/** A dialog open over the window. */
type WindowDialog =
  | { kind: "stack"; title: string; tasks: string[] }
  | { kind: "newProject" }
  | { kind: "specs" }
  | { kind: "memory" }
  | { kind: "appSettings"; section: SettingsSection; quotaScope?: string | undefined }
  | { kind: "addMachine" }
  | { kind: "machineSettings" }
  | { kind: "updates" }
  | { kind: "teamInbox"; taskId?: string | undefined }
  /** `initialRound`: straight to the report of that round. `initialRoutineId`: the list, with that routine marked. */
  | { kind: "routines"; initialRound?: number; initialRoutineId?: number }
  | { kind: "settings"; slug: string; fromMenu: boolean; editMember?: string }
  | { kind: "rename"; slug: string; fromMenu: boolean; workspace?: boolean; parentKey?: string; parentSection?: "open" | "archived" }
  | { kind: "describe"; slug: string; fromMenu: boolean }
  | {
      kind: "remove";
      slug: string;
      fromMenu: boolean;
      parentKey?: string;
      parentSection?: "open" | "archived";
      parentName?: string;
      targets: ProjectView[];
    }
  | { kind: "thread"; mode: ThreadMode; sourceSlug: string; fromMenu: boolean; parentKey?: string; parentSection?: "open" | "archived" };

/** Open context menu on either a project/thread row or a multi-thread parent head. */
type OpenMenu =
  | { kind: "thread"; slug: string; x: number; y: number }
  | { kind: "parent"; parentKey: string; section: "open" | "archived"; x: number; y: number };

/** Pending keyboard focus target after a project or parent move settles in the sidebar. */
type PendingFocusMove =
  | { kind: "project"; slug: string; to: keyof ProjectGroups }
  | { kind: "parent"; parentKey: string; slugs: string[]; to: keyof ProjectGroups };

/**
 * Whether a dialog is about the project `slug` while it is the one shown: its stack, specs,
 * memory, routines and Team inbox, and what was opened for it by name. The window's own (machines, updates, a
 * new project, the app's settings) are not.
 */
function dialogOfProject(dialog: WindowDialog, slug: string): boolean {
  switch (dialog.kind) {
    case "stack":
    case "specs":
    case "memory":
    case "routines":
    case "teamInbox":
      return true;
    case "rename":
    case "describe":
    case "settings":
      return dialog.slug === slug;
    case "remove":
      return dialog.targets.some((one) => one.slug === slug);
    case "thread":
      return dialog.sourceSlug === slug;
    default:
      return false;
  }
}

/**
 * Whether the host said it can do this when it was last reached on this connection (`scope`):
 * a brief drop takes nothing away, so what is shown for it neither goes nor starts over. Another
 * machine, or the same one connected to anew, is asked again.
 */
function useHostCould(state: LinkState, scope: string, capability: string): boolean {
  const live = state.kind === "connected" ? state.host?.capabilities?.includes(capability) === true : null;
  const [kept, setKept] = useState(() => ({ scope, could: live ?? false }));
  let next = kept;
  if (kept.scope !== scope) {
    next = { scope, could: live ?? false };
  } else if (live !== null && live !== kept.could) {
    next = { scope, could: live };
  }
  if (next !== kept) {
    // Adjusted while rendering, as `useLatchedConnection` is: what is returned is already the new one.
    setKept(next);
  }
  return next.could;
}

/**
 * What stands for the shell's machines until it has told them: Local, on a connection not yet
 * known. Its `connectionGen` only keys what is read from the host: no desktop control is pinned to it.
 */
const MACHINES_NOT_TOLD: MachinesState = {
  activeMachineId: "local",
  connectionGen: 1,
  appVersion: "",
  minProtocol: PROTOCOL_VERSION,
  maxProtocol: PROTOCOL_VERSION,
  machines: [],
};

/**
 * The host as it is reached for what must be sure (desktop control, a sign-in waited for): a
 * count that is one more each time the host is reached anew (a machine or a connection come to,
 * events missed, a heartbeat back after it was lost), and `null` while it is not reached, or is
 * not to be counted as reached (`live`). What the host told on an earlier reach is unconfirmed,
 * and an answer asked for on one is not taken on the next.
 */
function useHostReach(state: LinkState, connection: string, live = true): number | null {
  const of = live && state.kind === "connected" && desktopReached(state) ? `${connection}:${state.since}` : null;
  const [kept, setKept] = useState({ of, reach: 0 });
  let next = kept;
  if (kept.of !== of) {
    next = { of, reach: kept.reach + 1 };
    // Adjusted while rendering, as `useHostCould` is: what is returned is already the new one.
    setKept(next);
  }
  return of === null ? null : next.reach;
}

/**
 * The window: projects sidebar on the left and a resizable, collapsible workspace:
 *   [Counsel (0..3)] | [Chief (always)] | [Board (always)] | [Terminals (closed until clicked)]
 * Columns collapse via CSS `display: none` so mounted terminals never unmount or replay (`#17`).
 */
export function App({
  link,
  note,
  chooseFolder,
  machines,
  updates,
  notices = insideTheShell() ? noticesApi : undefined,
}: {
  link: Link;
  note?: string;
  chooseFolder?: () => Promise<string | null>;
  machines?: MachinesApi;
  /** The desktop shell's own updater; absent in a browser and in tests. */
  updates?: UpdatesApi | undefined;
  notices?: NoticesApi | undefined;
}) {
  const state = useLinkState(link);
  const [machinesState, setMachinesState] = useState(MACHINES_NOT_TOLD);
  // Whether the window is leaving the machine it is on, by a switch or by removing it.
  const [leavingMachine, setLeavingMachine] = useState(false);
  const [stagedUpdateByMachine, setStagedUpdateByMachine] = useState<Record<string, boolean>>({});
  const connectedHost = state.kind === "connected" ? state.host : undefined;
  const activeMachineId = machinesState.activeMachineId;
  const activeProfile =
    activeMachineId === "local" ? null : machinesState.machines.find((m) => m.id === activeMachineId) ?? null;
  const isRemote = activeMachineId !== "local";
  const activeMachineLabel = activeProfile ? activeProfile.label : "Local";
  /** One connection to one machine: what is read from its host is read afresh on another. */
  const connection = `${activeMachineId}:${machinesState.connectionGen}`;
  // Kept through a brief drop, so terminals shown through it stay mounted and resume (`R1`).
  const latched = useLatchedConnection(state, connection);
  const sessionScope = `${connection}:${latched.hostId ?? ""}`;
  // A host that keeps a shared CF4 browser profile, one that supports Computer Use, one that can say whether it has a screen, and one with quota thresholds.
  const canBrowserUse = useHostCould(state, connection, "browser-use");
  const canComputerUse = useHostCould(state, connection, "computer-use");
  const canHostCapabilities = useHostCould(state, connection, "host-capabilities");
  const canQuotaThresholds = useHostCould(state, connection, QUOTA_THRESHOLDS_CAPABILITY);
  const canContinueSessionId = useHostCould(state, connection, CONTINUE_SESSION_ID_CAPABILITY);
  const canSearchConsensus = useHostCould(state, connection, CONSENSUS_SEARCH_CAPABILITY);
  const canRoutines = useHostCould(state, connection, ROUTINES_CAPABILITY);
  const canOnDemandRoutines = useHostCould(state, connection, ROUTINE_ON_DEMAND_CAPABILITY);
  const canThreads = useHostCould(state, connection, PROJECT_THREADS_CAPABILITY);
  const since = state.kind === "connected" ? state.since : null;
  const quota = useQuotaStatus({
    bridge: link,
    supported: canQuotaThresholds && !leavingMachine,
    since,
    scope: sessionScope,
  });
  const showQuotaRail = canQuotaThresholds && (quota.status?.sources.length ?? 0) > 0;
  // The host's Desktop Lease, and the reach it was told on: one from before a drop or a lost heartbeat is unconfirmed.
  const desktopReach = useHostReach(state, connection);
  // Desktop control goes out pinned to the shell's connection it was pressed on, as to its host
  // and boot. Where a shell is there (`machines`), none goes out before it has told which
  // connection that is; a browser's preview has no shell, and no connection to name.
  const desktopConnection = {
    connectionGen: machinesState === MACHINES_NOT_TOLD ? undefined : machinesState.connectionGen,
    requireConnectionGen: machines !== undefined,
  };
  const desktopReachNow = useRef(desktopReach);
  desktopReachNow.current = desktopReach;
  const [desktopLease, setDesktopLease] = useState<DesktopLeaseTold | null>(null);
  useEffect(() => {
    setDesktopLease(null);
  }, [sessionScope]);
  const activeHostId = connectedHost?.hostId;
  const activeBootId = connectedHost?.bootId;
  /**
   * Takes a snapshot the host told on the reach it was asked for, or listened for, on: never one
   * that lands on a later reach or while the host is not reached, never one that does not name
   * the host and boot the window is on, and never one older than what is held.
   */
  const tellDesktopLease = useCallback(
    (next: DesktopLeaseSnapshot) => {
      if (desktopReach === null || desktopReach !== desktopReachNow.current || !activeHostId || !activeBootId || next.hostId !== activeHostId || next.bootId !== activeBootId) {
        return;
      }
      setDesktopLease((was) => desktopLeaseTold(was, next, desktopReach));
    },
    [desktopReach, activeHostId, activeBootId],
  );
  // Asked for on each reach: a connection, events missed, a heartbeat back after it was lost.
  useEffect(() => {
    const off = link.onEvent((event) => {
      if (event.event === "desktopLeaseChanged") {
        tellDesktopLease(event.snapshot);
      }
    });
    let live = true;
    if (desktopReach !== null && canComputerUse) {
      void link
        .request({ op: "desktopLeaseStatus" })
        .then((answer) => {
          if (live && answer.kind === "desktopLeaseStatus") {
            tellDesktopLease(answer.snapshot);
          }
        })
        .catch(() => undefined);
    }
    return () => {
      live = false;
      off();
    };
  }, [link, sessionScope, desktopReach, canComputerUse, tellDesktopLease]);
  // What Computer Use is set to on this host: ConsensFlow puts its control in the command bar, to enable it from.
  // Read once the host is reached. Settings tells of each answer the host gives it there after.
  const [computerUseMode, setComputerUseMode] = useState<CapabilityMode | null>(null);
  useEffect(() => {
    setComputerUseMode(null);
  }, [sessionScope]);
  useEffect(() => {
    if (since === null || !canComputerUse || !canHostCapabilities) {
      return;
    }
    let live = true;
    void link
      .request({ op: "hostCapabilitiesGet" })
      .then((answer) => {
        if (live && answer.kind === "hostCapabilities") {
          setComputerUseMode(answer.view.settings.computerUse);
        }
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [link, sessionScope, since, canComputerUse, canHostCapabilities]);
  // The host's CF4 browser, for who waits for a sign-in in it: every project on the host shares it.
  // Known only on the reach it was told on. A host that is gone, not answering or being left
  // has nothing waiting that could be opened or dismissed.
  const browserReach = useHostReach(state, connection, canBrowserUse && !leavingMachine);
  const browserReachNow = useRef(browserReach);
  browserReachNow.current = browserReach;
  const [browserAuthTold, setBrowserAuthTold] = useState<{ session: BrowserAuthSessionView; reach: number } | null>(null);
  const browserAuth = browserAuthTold?.reach === browserReach ? browserAuthTold.session : null;
  const browserAuthLatest = useRef<{ session: BrowserAuthSessionView; reach: number } | null>(null);
  if (browserAuthLatest.current?.reach !== browserReach) {
    browserAuthLatest.current = null;
  }
  const browserAuthSeq = useRef(0);
  const [browserViewerOpen, setBrowserViewerOpen] = useState(false);
  /** Persistent host-level browser cleanup warning (e.g. Dismiss removed the strip while browser teardown stayed pending). */
  const [browserWarning, setBrowserWarning] = useState<string | null>(null);
  /** Active login requests for which the headless remote viewer was already auto-opened in this window. */
  const autoViewedLogins = useRef(new Set<string>());
  /**
   * Takes what the host told of its browser on the reach it was asked for, or listened for, on:
   * never what lands on a later reach or while the host is not reached, and never a snapshot
   * older than the one held. Returns `true` iff accepted as current.
   */
  const tellBrowserAuth = useCallback((reach: number, next: BrowserAuthSessionView): boolean => {
    if (reach !== browserReachNow.current) {
      return false;
    }
    const current = browserAuthLatest.current?.reach === reach ? browserAuthLatest.current.session : null;
    if (current !== null && next.updatedAtMs < current.updatedAtMs) {
      return false;
    }
    browserAuthLatest.current = { session: next, reach };
    setBrowserAuthTold((was) => ({ session: newerBrowserAuth(was?.reach === reach ? was.session : null, next), reach }));
    return true;
  }, []);
  const refreshBrowserAuth = useCallback(
    (reach: number) => {
      const seq = browserAuthSeq.current;
      void link
        .request({ op: "browserAuthStatus" })
        .then((answer) => {
          if (answer.kind === "browserAuth" && browserAuthSeq.current === seq) {
            tellBrowserAuth(reach, answer.session);
          }
        })
        .catch(() => undefined);
    },
    [link, tellBrowserAuth],
  );
  // Told by the host as it changes, and read on each reach of it: what changed while it was gone was not told.
  useEffect(() => {
    if (browserReach === null) {
      return;
    }
    const off = link.onEvent((event) => {
      if (event.event === "browserAuthChanged") {
        tellBrowserAuth(browserReach, event.session);
      }
    });
    void link
      .request({ op: "browserAuthStatus" })
      .then((answer) => {
        if (answer.kind === "browserAuth") {
          tellBrowserAuth(browserReach, answer.session);
        }
      })
      .catch(() => undefined);
    return off;
  }, [link, browserReach, tellBrowserAuth]);

  const activeHeadlessLoginRequest =
    browserReach !== null &&
    browserAuth?.state === "awaitingLogin" &&
    browserAuth.interactiveViewerAvailable &&
    browserAuth.activeLoginOrigin !== undefined
      ? (browserAuth.pendingLoginRequests ?? []).find((one) => one.origin === browserAuth.activeLoginOrigin) ?? null
      : null;

  // On headless hosts, open the remote viewer once per new active login request ID without
  // interrupting an already-open viewer or re-auto-opening after the owner closes it.
  useEffect(() => {
    if (!activeHeadlessLoginRequest || browserViewerOpen || browserAuth?.viewerTokenActive) {
      return;
    }
    const key = `${activeMachineId}:${activeHeadlessLoginRequest.id}:${activeHeadlessLoginRequest.createdAtMs}`;
    if (autoViewedLogins.current.has(key)) {
      return;
    }
    autoViewedLogins.current.add(key);
    setBrowserViewerOpen(true);
  }, [activeMachineId, activeHeadlessLoginRequest, browserViewerOpen, browserAuth?.viewerTokenActive]);

  // Unmount the remote viewer immediately when disconnected or when manual sign-in ends.
  useEffect(() => {
    if (browserViewerOpen && (browserReach === null || browserAuth?.state !== "awaitingLogin" || !browserAuth.interactiveViewerAvailable)) {
      setBrowserViewerOpen(false);
    }
  }, [browserViewerOpen, browserReach, browserAuth?.state, browserAuth?.interactiveViewerAvailable]);

  // Clear host-scoped browser warning when switching machines/disconnecting or once browser reaches a clean state.
  useEffect(() => {
    setBrowserWarning(null);
  }, [browserReach]);
  useEffect(() => {
    if (browserAuth?.state === "authenticated" || browserAuth?.state === "idle") {
      setBrowserWarning(null);
    }
  }, [browserAuth?.state]);

  /**
   * Brings/focuses or reopens the host's CF4 browser for a pending login request (`focus_if_open: true`).
   * On headless hosts, ensures the remote manual browser is open/focused first (reopening it cleanly
   * if the user closed Chrome inside Xvnc) and then opens `BrowserViewerModal`.
   */
  const showBrowserLogin = async (request: BrowserLoginRequestView): Promise<string | null> => {
    const reach = browserReachNow.current;
    if (reach === null) {
      return `${activeMachineLabel} is not reached`;
    }
    browserAuthSeq.current += 1;
    try {
      const answer = await link.request({ op: "browserAuthOpen", url: request.url, focus_if_open: true });
      if (reach !== browserReachNow.current) {
        return null;
      }
      if (answer.kind !== "browserAuth") {
        refreshBrowserAuth(reach);
        return answer.kind === "error" ? answer.message : `the host answered ${answer.kind}`;
      }
      if (tellBrowserAuth(reach, answer.session)) {
        setBrowserWarning(null);
        const host = request.hostLabel || activeMachineLabel;
        if (answer.session.state === "awaitingLogin" && answer.session.interactiveViewerAvailable) {
          autoViewedLogins.current.add(`${activeMachineId}:${request.id}:${request.createdAtMs}`);
          setBrowserViewerOpen(true);
          setSaid(`CF4 browser opened on ${host}. Sign in in the remote viewer, then click Done.`);
        } else {
          setSaid(`CF4 browser shown on ${host}. Sign in there, then click Done.`);
        }
      }
      return null;
    } catch (error) {
      return reach === browserReachNow.current ? (error instanceof Error ? error.message : String(error)) : null;
    }
  };

  /** Completes manual sign-in in one click and hands the browser back to waiting agents (`browserAuthResume`). */
  const completeBrowserLogin = async (_request: BrowserLoginRequestView): Promise<string | null> => {
    const reach = browserReachNow.current;
    if (reach === null) {
      return `${activeMachineLabel} is not reached`;
    }
    browserAuthSeq.current += 1;
    try {
      const answer = await link.request({ op: "browserAuthResume" });
      if (reach !== browserReachNow.current) {
        return null;
      }
      if (answer.kind !== "browserAuth") {
        refreshBrowserAuth(reach);
        return answer.kind === "error" ? answer.message : `the host answered ${answer.kind}`;
      }
      if (tellBrowserAuth(reach, answer.session)) {
        setBrowserWarning(null);
        setSaid("Sign-in complete: agents resumed with the saved CF4 browser session.");
      }
      return null;
    } catch (error) {
      return reach === browserReachNow.current ? (error instanceof Error ? error.message : String(error)) : null;
    }
  };

  /** Dismisses an agent's request for a sign-in. Answers why the host did not, or `null` when it did. */
  const dismissLoginRequest = async (request: BrowserLoginRequestView): Promise<string | null> => {
    const reach = browserReachNow.current;
    if (reach === null) {
      return `${activeMachineLabel} is not reached`;
    }
    browserAuthSeq.current += 1;
    try {
      const answer = await link.request({ op: "browserLoginDismiss", request_id: request.id });
      if (reach !== browserReachNow.current) {
        return null;
      }
      if (answer.kind !== "browserAuth") {
        refreshBrowserAuth(reach);
        const message = answer.kind === "error" ? answer.message : `the host answered ${answer.kind}`;
        const latest = browserAuthLatest.current?.reach === reach ? browserAuthLatest.current.session : browserAuth;
        const stillPending = (latest?.pendingLoginRequests ?? []).some((one) => one.id === request.id);
        // When Dismiss already removed the pending request (e.g. `browser-cleanup-pending`, or a
        // `browserAuthChanged` event unmounted the strip before the error landed), surface the
        // warning in the persistent App banner so it is never lost or prefixed with "Not dismissed".
        if ((answer.kind === "error" && answer.code === "browser-cleanup-pending") || !stillPending) {
          setBrowserWarning(message);
          return null;
        }
        return message;
      }
      if (tellBrowserAuth(reach, answer.session)) {
        setBrowserWarning(null);
        setSaid(`Dismissed sign-in request for ${request.origin}.`);
      }
      return null;
    } catch (error) {
      return reach === browserReachNow.current ? (error instanceof Error ? error.message : String(error)) : null;
    }
  };
  // Machines left with Computer Use live on them. Kept on the machine come to, until dismissed.
  const [priorTargets, setPriorTargets] = useState<PriorTargetWarning[]>([]);
  const priorTargetIds = useRef(0);
  // The desktop this window is on, as it is at a press: a machine may be left from a dialog drawn earlier.
  const desktopHere = useRef({ connection: desktopConnection, snapshot: desktopLease?.snapshot ?? null, host: activeMachineLabel, tell: tellDesktopLease });
  desktopHere.current = { connection: desktopConnection, snapshot: desktopLease?.snapshot ?? null, host: activeMachineLabel, tell: tellDesktopLease };
  const { projects, problem: projectsProblem } = useProjects(link, since, sessionScope);
  const [project, setProject] = useState<string | null>(null);
  const { board: loadedBoard, problem: boardProblem, refresh } = useBoard(link, project, since, sessionScope);
  // A project selection renders once before the previous watch is cleared.
  const board = loadedBoard?.project.slug === project ? loadedBoard : null;
  const [blockedFilter, setBlockedFilter] = useState<string | null>(null);
  const blockedCount = board?.members.filter((member) => member.availability.state === "blocked").length ?? 0;
  const filterScope = `${sessionScope}:${project}`;
  const blockedOnly = blockedCount > 0 && blockedFilter === filterScope;
  useEffect(() => {
    if (!blockedCount || blockedFilter !== filterScope) setBlockedFilter(null);
  }, [blockedCount, blockedFilter, filterScope]);
  const approvals = useApprovalReviews(link, sessionScope, state, board, leavingMachine || boardProblem !== null);
  // Shown worker terminals per project: persists across project switching.
  const [shownIn, setShownIn] = useState<Record<string, string[]>>({});
  const [reveal, setReveal] = useState<{ member: string; task: string | null; n: number } | null>(null);
  const [lit, setLit] = useState<string | null>(null);
  // What is lit and what was gone to are one project's: its members' names are another's too.
  useEffect(() => {
    setLit(null);
    setReveal(null);
  }, [project]);
  const [openTask, setOpenTask] = useState<string | null>(null);
  const [dialog, setDialog] = useState<WindowDialog | null>(null);
  const dialogNow = useRef(dialog);
  dialogNow.current = dialog;
  // Tracks whether RemoveProjectDialog is actively exporting or removing so live list refreshes do not auto-close it.
  const removeBusyRef = useRef(false);
  const [menu, setMenu] = useState<OpenMenu | null>(null);
  const [said, setSaid] = useState<string | null>(null);
  // Folded multi-thread parent IDs persisted per `latched.hostId` (never `sessionScope`, so reconnects keep folds).
  const [foldedParentsState, setFoldedParentsState] = useState<{ hostId: string | undefined; ids: Set<string> }>(() => ({
    hostId: latched.hostId,
    ids: keptFoldedParents(latched.hostId),
  }));
  if (foldedParentsState.hostId !== latched.hostId) {
    setFoldedParentsState({ hostId: latched.hostId, ids: keptFoldedParents(latched.hostId) });
  }
  const foldedParents = foldedParentsState.ids;
  useEffect(() => {
    if (said === null) {
      return;
    }
    const timer = window.setTimeout(() => setSaid(null), 6000);
    return () => window.clearTimeout(timer);
  }, [said]);
  // The host's Computer Use: its control in the command bar, and under the bar only what is out of the ordinary.
  const computerUse = useComputerUse({
    bridge: link,
    hostId: connectedHost?.hostId ?? latched.hostId,
    bootId: connectedHost?.bootId ?? latched.bootId,
    ...desktopConnection,
    hostLabel: activeMachineLabel,
    connected: desktopReach !== null,
    supported: canComputerUse,
    leaving: leavingMachine,
    computerUseConsensFlow: computerUseMode === "consensflow",
    snapshot: desktopLease?.snapshot ?? null,
    confirmed: desktopLease !== null && desktopLease.reach === desktopReach,
    priorTargets,
    onDismissPriorTarget: (id) => setPriorTargets((list) => list.filter((one) => one.id !== id)),
    onSnapshot: tellDesktopLease,
    onSaid: setSaid,
  });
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
  const updateBanner = updates && showsUpdateBanner(updateSnapshot, dismissedUpdate) ? updateSnapshot : null;

  const [noticeSnapshot, setNoticeSnapshot] = useState<NoticesSnapshot | null>(null);
  const [noticesClosed, setNoticesClosed] = useState(false);
  const [noticeFailures, setNoticeFailures] = useState<Array<{ id: string; text: string; inlineIfPresent: boolean }>>([]);
  const acceptNotices = useCallback((next: NoticesSnapshot) => {
    // Events, reads and command replies can arrive in any order, even after the last row is gone.
    setNoticeSnapshot((current) => !current || next.revision > current.revision ? next : current);
  }, []);
  useEffect(() => {
    if (!notices) return;
    let live = true;
    let unsubscribe: (() => void) | undefined;
    const receive = (next: NoticesSnapshot) => {
      if (live) acceptNotices(next);
    };
    // Listen first. If registration fails, still try the one-time read.
    notices
      .onChanged(receive)
      .catch(() => undefined)
      .then(async (stop) => {
        if (!live) {
          stop?.();
          return;
        }
        unsubscribe = stop;
        receive(await notices.snapshot());
      })
      .catch(() => undefined);
    return () => {
      live = false;
      unsubscribe?.();
    };
  }, [notices, acceptNotices]);
  // Settings may fail to open, or open successfully and fail to save the dismissal.
  // Use the latest snapshot to place the error regardless of which message arrived first.
  const startup = notices ? noticeSnapshot?.notices ?? [] : [];
  const noticeWarnings = noticeFailures.filter(
    (failure) => !failure.inlineIfPresent || !startup.some((notice) => notice.id === failure.id),
  );
  const visibleNotices = startup.map((notice) => {
    const failure = noticeFailures.find((one) => one.inlineIfPresent && one.id === notice.id);
    return failure ? { ...notice, error: failure.text } : notice;
  });
  const noticeBanners = visibleNotices.filter((notice) => notice.surface === "banner");
  const modalNotices = visibleNotices.filter((notice) => notice.surface === "modal");
  const clearNoticeFailure = (id: string) => {
    if (noticeFailures.length) setNoticeFailures((current) => current.filter((failure) => failure.id !== id));
  };
  const runNoticeAction: NoticeActionHandler = async (id, kind) => {
    if (!notices) return;
    const dismiss = kind === "dismiss" || kind === "dismissForever";
    clearNoticeFailure(id);
    try {
      const next = dismiss ? await notices.dismiss(id, kind === "dismissForever") : await notices.runAction(id, kind);
      acceptNotices(next);
    } catch (error) {
      if (!dismiss && kind !== "openLocalNetworkSettings") throw error;
      const failure = { id, text: errorText(error), inlineIfPresent: kind === "openLocalNetworkSettings" };
      setNoticeFailures((current) => [...current, failure]);
    }
  };
  const hostLine = state.kind === "noHost" || state.kind === "connecting" || Boolean(state.health && state.health.status !== "connected");
  const inboxItems = inboxItemsOf(projects, board, state.kind === "connected", canRoutines);
  const hasBanners =
    computerUse.warnings.length > 0 || browserWarning !== null || hostLine || updateBanner !== null ||
    noticeWarnings.length > 0 || noticeBanners.length > 0 || inboxItems.length > 0;
  // Archived projects stay folded under their count until asked for, anew on each host.
  const [archivedOpen, setArchivedOpen] = useState(false);
  // An act on a project or parent moves its card to another group. Where the keyboard was on that
  // card/head: the group it follows it to, once the list shows the move.
  const focusAfterMove = useRef<PendingFocusMove | null>(null);

  const [inboxShown, setInboxShown] = useState<InboxShown>(null);
  const refreshNow = useRef(refresh);
  refreshNow.current = refresh;
  // What the inbox dialog was last told to show, at once: `open` may show another project's.
  const inboxShownNow = useRef<InboxShown>(null);
  const inboxRead = useRef<InboxRead | null>(null);
  inboxRead.current ??= new InboxRead({
    bridge: link,
    onShown: (shown) => {
      inboxShownNow.current = shown;
      setInboxShown(shown);
    },
    onRead: () => refreshNow.current(),
  });
  const openInbox = () => {
    if (board) {
      inboxRead.current?.open(board.project.slug);
    }
  };
  // The host can change after the Inbox, or a project's card, is drawn. Check the live link again at the press.
  const hostCanNow = (capability: string) => {
    const current = link.state();
    return current.kind === "connected" && current.host?.capabilities?.includes(capability) === true;
  };
  const canDismissQuestion = () => hostCanNow("question-dismiss");
  /**
   * From the inbox line: that project's Inbox, over that project. A read of another project's
   * still under way (its dialog shut meanwhile) is shown instead, as `InboxRead` does, and the
   * window goes to that project, so the dialog and the board shown are of one project.
   */
  const openInboxOf = (slug: string) => {
    inboxRead.current?.open(slug);
    const to = inboxShownNow.current?.project ?? slug;
    const target = projectsNow.current?.find((one) => one.slug === to);
    if (target?.workspace !== undefined) {
      unfoldParentOf(String(target.workspace.id));
    }
    if (to !== project) {
      setProject(to);
      setOpenTask(null);
    }
    setDialog(null);
    setMenu(null);
  };

  const refreshMachines = useCallback(async () => {
    if (!machines) return;
    try {
      const next = await machines.list();
      setMachinesState(next);
    } catch {
      // Non-fatal: the switcher keeps Local until the registry loads. The connection stays not
      // told, so desktop control stays withheld: none is pinned to a guess.
    }
  }, [machines]);

  useEffect(() => {
    void refreshMachines();
  }, [refreshMachines]);

  const resetSessionView = () => {
    justStarted.current = null;
    removeBusyRef.current = false;
    shownWorkspaceRef.current = { scope: sessionScope, slug: null, workspaceId: null };
    setProject(null);
    setOpenTask(null);
    setShownIn({});
    setReveal(null);
    setDialog(null);
    setMenu(null);
    setSaid(null);
    setArchivedOpen(false);
    focusAfterMove.current = null;
    projectActs.leave();
    inboxRead.current?.shut();
    setInboxShown(null);
  };

  /**
   * Leaves the machine the window is on, by `leave`: a switch to another, or its own removal.
   * Rejects, with the window still on the machine, where `leave` does.
   *
   * Desktop control live on the machine is stopped first, while the link still leads to it. One
   * Stop, pinned to that host and boot and to the connection being left, and never sent again, so
   * nothing of it can land on the machine the window comes to. From before the Stop goes out the
   * machine's supervision is not renewed: a Stop not answered yet is never outlasted by a Renew
   * sent after it.
   */
  const leaveMachine = async (leave: () => Promise<MachinesState>) => {
    // Drawn before anything is sent, wherever this is called from: the renewing of Computer Use ends with it.
    flushSync(() => setLeavingMachine(true));
    try {
      const { connection, snapshot, host, tell } = desktopHere.current;
      const departure = await departDesktop(link, snapshot, desktopReached(link.state()), connection);
      if (departure?.first.snapshot) {
        tell(departure.first.snapshot);
      }
      const next = await leave();
      if (departure) {
        const id = ++priorTargetIds.current;
        setPriorTargets((list) => [...list, { id, host, result: departure.first }]);
        // An answer that comes after the machine is left only changes what is said of it.
        void departure.late?.then((result) => setPriorTargets((list) => list.map((one) => (one.id === id ? { ...one, result } : one))));
      }
      // Nothing that was the machine's is kept to act on where the window now is.
      resetSessionView();
      setDesktopLease(null);
      setMachinesState(next);
      link.retryNow?.();
    } finally {
      setLeavingMachine(false);
    }
  };

  const selectMachine = async (machineId: string) => {
    if (!machines) return;
    try {
      await leaveMachine(() => machines.select(machineId));
    } catch (err) {
      setSaid(err instanceof Error ? err.message : String(err));
    }
  };

  const justStarted = useRef<string | null>(null);
  // Last known workspace ID of the shown project on the current host scope, so removing the shown
  // thread prefers a remaining sibling thread before falling back to another project.
  const shownWorkspaceRef = useRef<{ scope: string; slug: string | null; workspaceId: number | null }>({
    scope: sessionScope,
    slug: null,
    workspaceId: null,
  });
  useEffect(() => {
    const listed = projects?.map((one) => one.slug) ?? null;
    if (project !== null && listed?.includes(project) && justStarted.current === project) {
      justStarted.current = null;
    }
    // The shown project is gone from the list (removed elsewhere), unless it was only just
    // started and the list has yet to name it: what was open on it goes too, and the window's
    // own dialogs (machines, updates, a new project, the app's settings) stay — as does a busy
    // Remove dialog actively deleting multiple threads.
    const gone = project !== null && listed !== null && !listed.includes(project) && project !== justStarted.current ? project : null;
    if (gone !== null) {
      setOpenTask(null);
      setDialog((was) => (was && dialogOfProject(was, gone) && !(was.kind === "remove" && removeBusyRef.current) ? null : was));
    }
    // A project's menu goes with its project, shown or not, unless it was only just started.
    if (listed !== null) {
      setMenu((was) => {
        if (was === null) return null;
        if (was.kind === "thread") {
          return !listed.includes(was.slug) && was.slug !== justStarted.current ? null : was;
        }
        const parentStillExists = parentsOf(projects ?? []).some((one) => one.key === was.parentKey);
        return parentStillExists ? was : null;
      });
    }
    const preferredWorkspaceId =
      gone !== null && shownWorkspaceRef.current.scope === sessionScope && shownWorkspaceRef.current.slug === gone
        ? shownWorkspaceRef.current.workspaceId
        : null;
    const next = projectToShow(projects, project, justStarted.current, preferredWorkspaceId);
    if (next !== null) {
      setProject(next);
    } else if (gone !== null) {
      // It was the last one: no project is shown.
      setProject(null);
    }
  }, [projects, project, sessionScope]);

  const chief = useMemo(() => board?.members.find((m) => m.role === "chief") ?? null, [board]);
  const counsels = useMemo(
    () => board?.members.filter((m) => m.role === "counsel") ?? [],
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
  const hasShownTerminals = shownWorkers.length > 0;

  const { main, folds, present, resolved, gridTemplateColumns, resizing, setFocusedColumn, foldPanel, toggleWorkspaceColumn, unfoldColumn, dividerHandlers } =
    useWorkspaceLayout({ hasBoard: board !== null, hasCounsel: counsels.length > 0, hasShownTerminals });

  const boardCol = resolved.find((c) => c.id === "board");
  const terminalsCol = resolved.find((c) => c.id === "terminals");

  // A folded panel is peeked at from its rail (`useRailPeek`), by a pointer that stays there: one
  // that crosses the window's edge, or a rail between open columns, opens nothing. ProjectMenu
  // lives outside the Projects rail and keeps the list up until it closes.
  const projectsPeek = useRailPeek({ folded: folds.projects, panel: ".projects" });
  // The Board floats under the task drawer, and stays up while it is typed in or asked about.
  const boardPeek = useRailPeek({ folded: boardCol?.collapsed ?? false, panel: ".col-body", holds: inUse, under: ".drawer" });
  const boardPeekAt = boardPeek.open ? peekPlacement(resolved, "board") : null;
  // A task opened from the floating Board has its drawer in the Board's place.
  const dismissBoardPeek = boardPeek.dismiss;
  useEffect(() => {
    if (openTask !== null) dismissBoardPeek();
  }, [openTask, dismissBoardPeek]);

  const current = projects?.find((one) => one.slug === project);
  // Projects in one folder may go by one name: where another parent shares the folder, the slug is said too.
  const saidOf = (one: ProjectView) => projectSaid(projects ?? [], one);
  const currentTitle = current ? projectTitle(projects ?? [], current) : "No project";
  const currentPeers = current ? parentPeersInFolder(projects ?? [], current) : [];
  const canArchive = state.kind === "connected" && state.host?.capabilities?.includes("project-archive") === true;
  const canNativeSpecs =
    state.kind === "connected" && state.host?.capabilities !== undefined
      ? state.host.capabilities.includes("native-specs")
      : undefined;
  // One act at a time on each project of this host, from its card here or from the line over its board.
  const projectActs = useProjectActs(link, sessionScope, canArchive, () => hostCanNow("project-archive"));
  const cardOf = (slug: string) => `.project[data-slug="${CSS.escape(slug)}"]`;
  const parentHeadOf = (parentKey: string, section?: "open" | "archived") => {
    const base = `.project-parent[data-parent="${CSS.escape(parentKey)}"] .project-parent-toggle`;
    if (section === "archived") return `.project-group[data-group="archived"] ${base}`;
    if (section === "open") return `.project-group:not([data-group="archived"]) ${base}`;
    return base;
  };
  /** The keyboard, to `selector` in the list of projects: to the rail's arrow while the list is folded away. */
  const focusInProjects = (selector: string) =>
    document.querySelector<HTMLElement>(folds.projects && !projectsPeek.open ? ".sidebar .fold-icon" : selector)?.focus();
  const focusProject = (slug: string) => focusInProjects(`${cardOf(slug)} .project-select`);
  const focusParent = (parentKey: string, section?: "open" | "archived") => focusInProjects(parentHeadOf(parentKey, section));

  const knownParentIdsOf = (list: readonly ProjectView[] | null): Set<string> | undefined => {
    if (!list) return undefined;
    const ids = new Set<string>();
    for (const one of list) {
      if (one.workspace !== undefined) ids.add(String(one.workspace.id));
    }
    return ids;
  };
  const toggleParentFold = useCallback((foldId: string) => {
    setFoldedParentsState((was) => {
      const next = new Set(was.ids);
      if (next.has(foldId)) next.delete(foldId);
      else next.add(foldId);
      keepFoldedParents(was.hostId, next, knownParentIdsOf(projectsNow.current));
      return { hostId: was.hostId, ids: next };
    });
  }, []);
  const unfoldParentOf = useCallback((foldId: string | null | undefined) => {
    if (!foldId) return;
    setFoldedParentsState((was) => {
      if (!was.ids.has(foldId)) return was;
      const next = new Set(was.ids);
      next.delete(foldId);
      keepFoldedParents(was.hostId, next, knownParentIdsOf(projectsNow.current));
      return { hostId: was.hostId, ids: next };
    });
  }, []);

  // Auto-unfold a folded parent when navigating to a thread inside it (never on initial load or
  // direct host switch, so persisted folds survive reload, reconnect, and switching hosts).
  const prevProjectRef = useRef<{ scope: string; slug: string | null }>({ scope: sessionScope, slug: null });
  useEffect(() => {
    const prev = prevProjectRef.current;
    if (prev.scope !== sessionScope || !projects) {
      prevProjectRef.current = { scope: sessionScope, slug: null };
      return;
    }
    const target = project !== null ? projects.find((one) => one.slug === project) : undefined;
    if (!target) {
      prevProjectRef.current = { scope: sessionScope, slug: null };
      return;
    }
    shownWorkspaceRef.current = { scope: sessionScope, slug: target.slug, workspaceId: target.workspace?.id ?? null };
    prevProjectRef.current = { scope: sessionScope, slug: target.slug };
    if (prev.slug === null || prev.slug === target.slug) {
      return;
    }
    if (target.workspace !== undefined) {
      unfoldParentOf(String(target.workspace.id));
    }
  }, [project, projects, sessionScope, unfoldParentOf]);

  // Auto-unfold a folded parent when a new thread is added to it (whether from this window or cf4 CLI).
  const prevSlugsRef = useRef<{ scope: string; hostId: string | undefined; slugs: Set<string> | null }>({
    scope: sessionScope,
    hostId: latched.hostId,
    slugs: null,
  });
  useEffect(() => {
    if (prevSlugsRef.current.hostId !== latched.hostId || prevSlugsRef.current.scope !== sessionScope) {
      // Never seed from `projects` on the render that switches host/scope: `useProjects` still holds
      // the previous host's list until its own reset effect commits `null`.
      prevSlugsRef.current = { scope: sessionScope, hostId: latched.hostId, slugs: null };
      return;
    }
    if (!projects) {
      prevSlugsRef.current = { scope: sessionScope, hostId: latched.hostId, slugs: null };
      return;
    }
    const prev = prevSlugsRef.current.slugs;
    const nextSlugs = new Set(projects.map((one) => one.slug));
    prevSlugsRef.current = { scope: sessionScope, hostId: latched.hostId, slugs: nextSlugs };
    if (!prev) {
      return;
    }
    for (const one of projects) {
      if (!prev.has(one.slug) && one.workspace !== undefined) {
        unfoldParentOf(String(one.workspace.id));
      }
    }
  }, [projects, latched.hostId, sessionScope, unfoldParentOf]);

  // Once the list shows a card or parent moved to its new group, the keyboard that was on it follows:
  // to the card/head, or to the fold it went under. A closed thread may remain visible inside its
  // active parent card, so locate it within its parent's effective group as well.
  useEffect(() => {
    const moved = focusAfterMove.current;
    if (!moved || !projects) {
      return;
    }
    if (moved.kind === "parent") {
      const parent = parentsOf(projects).find((each) => each.key === moved.parentKey);
      const allMoved =
        parent !== undefined &&
        moved.slugs.length > 0 &&
        moved.slugs.every((slug) => {
          const thread = parent.threads.find((each) => each.slug === slug);
          return thread !== undefined && projectGroup(thread, canRoutines) === moved.to;
        });
      if (!allMoved) {
        return;
      }
      focusAfterMove.current = null;
      const focused = document.activeElement;
      if (focused === null || focused === document.body) {
        if (moved.to === "archived" && !archivedOpen) {
          focusInProjects(".projects-archive-toggle");
          return;
        }
        focusParent(moved.parentKey, moved.to === "archived" ? "archived" : "open");
      }
      return;
    }
    const one = projects.find((each) => each.slug === moved.slug);
    if (!one || projectGroup(one, canRoutines) !== moved.to) {
      return;
    }
    focusAfterMove.current = null;
    const focused = document.activeElement;
    if (focused === null || focused === document.body) {
      if (moved.to === "archived" && !archivedOpen) {
        focusInProjects(".projects-archive-toggle");
        return;
      }
      const multi = canThreads && hasSiblingThreads(projects, one);
      if (multi && one.workspace !== undefined) {
        const foldId = String(one.workspace.id);
        const targetGroup =
          moved.to === "archived"
            ? "archived"
            : groupOfParent(
                projects.filter((each) => !each.archived && each.workspace?.id === one.workspace!.id),
                canRoutines,
              );
        if (foldedParents.has(foldId)) {
          focusInProjects(`.project-group[data-group="${targetGroup}"] ${parentHeadOf(`ws:${one.workspace.id}`)}`);
          return;
        }
      }
      focusInProjects(`${cardOf(moved.slug)} .project-select`);
    }
    // Only a change of the list moves a card.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projects]);

  const allParents = useMemo(() => parentsOf(projects ?? []), [projects]);
  const openThreadDialog = (
    mode: ThreadMode,
    sourceSlug: string,
    fromMenu: boolean,
    parentKey?: string,
    parentSection?: "open" | "archived",
  ) => {
    setDialog({
      kind: "thread",
      mode,
      sourceSlug,
      fromMenu,
      ...(parentKey ? { parentKey } : {}),
      ...(parentSection ? { parentSection } : {}),
    });
  };
  const openRemoveSingle = (slug: string, fromMenu: boolean, fallback?: ProjectView) => {
    const target = projects?.find((one) => one.slug === slug) ?? fallback;
    if (!target) return;
    setDialog({ kind: "remove", slug, fromMenu, targets: [{ ...target }] });
  };
  const closeMenu = (back: Back) => {
    const was = menu;
    setMenu(null);
    if (!was) return;
    const restore = () => {
      if (was.kind === "parent") focusParent(was.parentKey, was.section);
      else focusProject(was.slug);
    };
    if (back === "now") {
      restore();
    } else {
      setTimeout(() => {
        const focused = document.activeElement;
        if (focused === null || focused === document.body) {
          restore();
        }
      });
    }
  };
  const actOnParent = async (parent: ParentProject, section: "open" | "archived", act: ProjectAct) => {
    const targets =
      act === "close"
        ? parent.threads.filter((one) => {
            const g = projectGroup(one, canRoutines);
            return g === "active" || g === "paused";
          })
        : act === "archive"
          ? parent.threads.filter((one) => !one.archived)
          : act === "restore"
            ? parent.threads.filter((one) => Boolean(one.archived))
            : section === "open"
              ? parent.threads.filter((one) => !one.archived)
              : parent.threads;
    if (targets.length === 0) return;
    const parentEl = document.querySelector(parentHeadOf(parent.key, section))?.closest(".project-parent");
    const follow: PendingFocusMove | null = parentEl?.contains(document.activeElement)
      ? { kind: "parent", parentKey: parent.key, slugs: targets.map((one) => one.slug), to: PROJECT_ACTS[act].to }
      : null;
    if (follow) {
      focusAfterMove.current = follow;
    }
    const outcome = await runParentAct(
      projectActs,
      targets.map((one) => ({ slug: one.slug, label: threadName(one) })),
      act,
    );
    if ((outcome.leftHost || outcome.succeeded.length < targets.length) && focusAfterMove.current === follow) {
      focusAfterMove.current = null;
    }
    if (outcome.leftHost) {
      return;
    }
    if (outcome.words !== null) {
      setSaid(outcome.words);
    }
    if (act === "archive" && outcome.succeeded.length > 0 && shownNow.current !== null && outcome.succeeded.includes(shownNow.current)) {
      const archivedCurrent = shownNow.current;
      setProject(nextProjectAfterArchive(projectsNow.current ?? [], archivedCurrent, outcome.succeeded));
      setOpenTask(null);
      setDialog((was) => (was && outcome.succeeded.some((slug) => dialogOfProject(was, slug)) ? null : was));
      setMenu((was) => (was?.kind === "thread" && outcome.succeeded.includes(was.slug) ? null : was));
    }
    refresh();
  };
  const chosen = (action: ProjectAction) => {
    const was = menu;
    setMenu(null);
    if (!was) return;
    if (was.kind === "parent") {
      const parent = allParents.find((one) => one.key === was.parentKey);
      if (!parent) return;
      const nonArchived = parent.threads.filter((one) => !one.archived);
      const source = nonArchived.find((one) => one.slug === project) ?? nonArchived[0] ?? parent.threads[0];
      if (!source) return;
      switch (action) {
        case "newThread":
          openThreadDialog("new", source.slug, true, parent.key, was.section);
          return;
        case "renameParent":
          setDialog({
            kind: "rename",
            slug: source.slug,
            fromMenu: true,
            workspace: true,
            parentKey: parent.key,
            parentSection: was.section,
          });
          return;
        case "closeAll":
          focusParent(parent.key, was.section);
          void actOnParent(parent, was.section, "close");
          return;
        case "archiveParent":
          focusParent(parent.key, was.section);
          void actOnParent(parent, was.section, "archive");
          return;
        case "restoreParent":
          focusParent(parent.key, was.section);
          void actOnParent(parent, was.section, "restore");
          return;
        case "removeParent":
          setDialog({
            kind: "remove",
            slug: source.slug,
            fromMenu: true,
            parentKey: parent.key,
            parentSection: was.section,
            parentName: parent.name,
            targets: parent.threads.map((one) => ({ ...one })),
          });
          return;
        default:
          return;
      }
    }
    const slug = was.slug;
    switch (action) {
      case "newThread":
        openThreadDialog("new", slug, true);
        return;
      case "fork":
        openThreadDialog("fork", slug, true);
        return;
      case "close":
      case "resume":
      case "archive":
      case "restore":
        focusProject(slug);
        void actOnProject(slug, action);
        return;
      case "settings":
        setProject(slug);
        setOpenTask(null);
        setDialog({ kind: "settings", slug, fromMenu: true });
        return;
      case "rename":
      case "describe":
        setDialog({ kind: action, slug, fromMenu: true });
        return;
      case "remove":
        openRemoveSingle(slug, true);
        return;
      default:
        return;
    }
  };
  const closeDialog = (opened: WindowDialog) => {
    if (dialogNow.current !== opened) {
      return;
    }
    setDialog((now) => (now === opened ? null : now));
    if ("fromMenu" in opened && opened.fromMenu) {
      const parentKey = "parentKey" in opened ? opened.parentKey : undefined;
      const parentSection = "parentSection" in opened ? opened.parentSection : undefined;
      const slug = "slug" in opened ? opened.slug : "sourceSlug" in opened ? opened.sourceSlug : undefined;
      setTimeout(() => {
        if (dialogNow.current !== null) return;
        if (parentKey) focusParent(parentKey, parentSection);
        else if (slug) focusProject(slug);
      });
    }
  };
  const ofDialog = dialog && "slug" in dialog ? projects?.find((one) => one.slug === dialog.slug) : undefined;
  const ofThreadDialog = dialog?.kind === "thread" ? projects?.find((one) => one.slug === dialog.sourceSlug) : undefined;
  const threadDialogSources = useMemo(() => {
    if (!ofThreadDialog || !projects) return ofThreadDialog ? [ofThreadDialog] : [];
    if (ofThreadDialog.workspace === undefined) return [ofThreadDialog];
    return projects.filter((one) => !one.archived && one.workspace?.id === ofThreadDialog.workspace!.id);
  }, [ofThreadDialog, projects]);

  const menuProps = useMemo((): { name: string; items: ProjectMenuItem[] } | null => {
    if (!menu) return null;
    if (menu.kind === "parent") {
      const parent = allParents.find((one) => one.key === menu.parentKey);
      if (!parent) return null;
      const cardThreads = menu.section === "archived"
        ? parent.threads.filter((one) => Boolean(one.archived))
        : parent.threads.filter((one) => !one.archived);
      const items: ProjectMenuItem[] = [];
      if (canThreads && menu.section === "open" && cardThreads.length > 0) {
        items.push({ action: "newThread", label: "New thread…" });
      }
      if (canThreads) {
        items.push({ action: "renameParent", label: "Rename project…" });
      }
      if (menu.section === "open") {
        const anyRunningOrPaused = cardThreads.some((one) => {
          const g = projectGroup(one, canRoutines);
          return g === "active" || g === "paused";
        });
        if (anyRunningOrPaused) {
          items.push({ action: "closeAll", label: "Close all", separate: items.length > 0 });
        } else if (canArchive) {
          items.push({ action: "archiveParent", label: "Archive", separate: items.length > 0 });
        }
      } else if (canArchive) {
        items.push({ action: "restoreParent", label: "Restore", separate: items.length > 0 });
      }
      items.push({ action: "removeParent", label: "Remove project…", danger: true });
      return { name: parent.name, items };
    }
    const one = projects?.find((candidate) => candidate.slug === menu.slug);
    const isMulti = Boolean(canThreads && one && hasSiblingThreads(projects ?? [], one));
    const items: ProjectMenuItem[] = [];
    const offerThreadStart = Boolean(canThreads && one && !one.archived);
    if (offerThreadStart) {
      items.push({ action: "newThread", label: "New thread…" });
      items.push({ action: "fork", label: "Fork…" });
    }
    items.push({ action: "rename", label: "Rename…", ...(offerThreadStart ? { separate: true } : {}) });
    items.push({ action: "describe", label: "Description…" });
    items.push({ action: "settings", label: "Project settings…" });
    if (isMulti && one) {
      const g = projectGroup(one, canRoutines);
      let firstAct = true;
      const addAct = (action: "close" | "resume" | "archive" | "restore", label: string) => {
        items.push({ action, label, ...(firstAct ? { separate: true } : {}) });
        firstAct = false;
      };
      if (g === "active") {
        addAct("close", "Close");
      } else if (g === "paused") {
        addAct("close", "Close");
        addAct("resume", "Resume");
      } else if (g === "closed") {
        addAct("resume", "Resume");
        if (canArchive) addAct("archive", "Archive");
      } else if (g === "archived" && canArchive) {
        addAct("restore", "Restore");
      }
    }
    items.push({ action: "remove", label: isMulti ? "Remove thread…" : "Remove project…", danger: true });
    return { name: one ? saidOf(one) : menu.slug, items };
  }, [menu, allParents, projects, canThreads, canRoutines, canArchive]);
  const task: TaskView | undefined = board?.tasks.find((one) => one.id === openTask);
  const waiting = board ? waitingForYou(board).inboxCount : 0;
  const routinesAttention = board?.routinesAttention ?? 0;

  const showTerminal = (member: string, taskId: string | null = null) => {
    if (!board) return;
    const found = board.members.find((one) => one.name === member);
    const role = found?.role;
    if (role === "chief") {
      unfoldColumn("chief");
      setLit(member);
    } else if (role === "counsel") {
      unfoldColumn("counsel");
      setLit(member);
    } else if (role !== undefined && takesTasks(role)) {
      if (!shown.includes(member)) {
        setShownIn((was) => ({ ...was, [board.project.slug]: [...(was[board.project.slug] ?? []), member] }));
      }
      unfoldColumn("terminals");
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

  // The project shown when an answer comes back: another may have been chosen while it was waited for.
  const shownNow = useRef(project);
  shownNow.current = project;
  const projectsNow = useRef(projects);
  projectsNow.current = projects;
  /**
   * An act from a project's card. Each moves the card to another group: Close to Closed, Resume to
   * Active, Archive to Archived, and Restore back to Closed, starting nothing. Archived while it
   * is the one shown, the window goes to the next project still in use, and what was open on the
   * archived one is shut. An answer that comes after the window went to another host changes nothing here.
   */
  const actOnProject = async (slug: string, act: ProjectAct) => {
    const follow: PendingFocusMove | null = document.querySelector(cardOf(slug))?.contains(document.activeElement)
      ? { kind: "project", slug, to: PROJECT_ACTS[act].to }
      : null;
    const asked = projectActs.run(slug, act);
    if (!asked) {
      return;
    }
    if (follow) {
      focusAfterMove.current = follow;
    }
    const result = await asked;
    // This card stays where it is, or its answer is of a host the window has left. Another's move,
    // asked for since, is still followed.
    if (!result?.ok && focusAfterMove.current === follow) {
      focusAfterMove.current = null;
    }
    if (!result) {
      return;
    }
    if (result.words !== null) {
      setSaid(result.words);
    }
    if (result.ok && act === "archive" && shownNow.current === slug) {
      setProject(nextProjectAfterArchive(projectsNow.current ?? [], slug));
      setOpenTask(null);
      setDialog((was) => (was && dialogOfProject(was, slug) ? null : was));
      setMenu((was) => (was?.kind === "thread" && was.slug === slug ? null : was));
    }
    refresh();
  };
  const openStack =
    dialog?.kind === "stack" && board
      ? dialog.tasks
          .map((id) => board.tasks.find((one) => one.id === id))
          .filter((one): one is TaskView => one !== undefined)
      : [];

  const recovery: RecoveryContext | undefined = board
    ? {
        board,
        actions: {
          onChanged: refresh,
          onSaid: setSaid,
          onOpenTask: (one) => setOpenTask(one.id),
          onTeamSettings: (editMember) => setDialog({ kind: "settings", slug: board.project.slug, fromMenu: false, editMember }),
        },
      }
    : undefined;

  return (
    <div className="shell" data-projects={folds.projects ? "hidden" : "shown"} data-quota-rail={showQuotaRail ? "shown" : undefined}>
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
          <span className="brand-name">ConsensFlow</span>
        </span>
        {machines ? (
          <MachineSwitcher
            activeMachineId={activeMachineId}
            machines={machinesState.machines}
            linkState={state}
            appVersion={machinesState.appVersion}
            stagedUpdate={Boolean(stagedUpdateByMachine[activeMachineId])}
            switching={leavingMachine}
            onSelect={(id) => void selectMachine(id)}
            onAddMachine={() => setDialog({ kind: "addMachine" })}
            onOpenSettings={() => setDialog({ kind: "machineSettings" })}
            {...(updates ? { onOpenUpdates: () => setDialog({ kind: "updates" }), updateBadge: updateDot } : {})}
          />
        ) : null}
        <ComputerUseControl use={computerUse} isRemote={isRemote} />
        <div className="session-id">
          {/* In full on hover: the name is cut short where the bar has no room for it. */}
          <h1 title={current ? currentTitle : undefined}>{currentTitle}</h1>
          {current?.archived ? <span className="project-state">archived</span> : null}
          {current && currentPeers.length > 0 ? (
            <span className="project-shared" title={`Shares this folder with ${projectsNamed(currentPeers)}: files and Git are shared, each board is its own`}>
              {current.slug} · shared folder
            </span>
          ) : null}
          <span className="project-directory">{current?.dir}</span>
        </div>
        {note ? <span className="bar-note">{note}</span> : null}
        <span className="spacer" />
        <button type="button" className="quiet-button" data-waiting={waiting > 0 ? "true" : undefined} disabled={!board} onClick={openInbox}>
          Inbox{waiting > 0 ? ` (${waiting})` : ""}
        </button>
        <button type="button" className="quiet-button" disabled={!board} onClick={() => setDialog({ kind: "teamInbox" })}>
          Team inbox
        </button>
        <button type="button" className="quiet-button" disabled={!board} onClick={() => setDialog({ kind: "specs" })}>
          Project specs
        </button>
        <button type="button" className="quiet-button" disabled={!board} onClick={() => setDialog({ kind: "memory" })}>
          Project memory
        </button>
        {canRoutines ? (
          <button
            type="button"
            className="quiet-button bar-routines"
            data-waiting={routinesAttention > 0 ? "true" : undefined}
            aria-label={routinesAttention > 0 ? `Routines, ${routinesAttention} to look at` : "Routines"}
            title={routinesAttention > 0 ? `${routinesAttention} ${routinesAttention === 1 ? "routine needs" : "routines need"} attention` : "Routines"}
            disabled={!board}
            onClick={() => setDialog({ kind: "routines" })}
          >
            <Icon paths={ICONS.routine} />
            <span className="bar-routines-name">Routines</span>
            {routinesAttention > 0 ? <span>({routinesAttention})</span> : null}
          </button>
        ) : null}
        <button type="button" className="quiet-button" disabled={!board || !project} onClick={() => project && setDialog({ kind: "settings", slug: project, fromMenu: false })}>
          Project settings
        </button>
        <button type="button" className="primary-button" disabled={state.kind !== "connected"} onClick={() => setDialog({ kind: "newProject" })}>
          New project
        </button>
        {/* The host's own settings: there with no project open, as long as a host is reached. */}
        <button
          type="button"
          className="icon-button bar-gear"
          aria-label="Settings"
          title="Settings"
          disabled={state.kind !== "connected"}
          onClick={() => setDialog({ kind: "appSettings", section: "rules" })}
        >
          <Icon paths={ICONS.gear} />
        </button>
      </header>

      {hasBanners ? (
        <div className="shell-banners">
          {/* First in the stack: a warning of Computer Use is not pushed down by what else is said here. */}
          <ComputerUseWarnings warnings={computerUse.warnings} />
          {browserWarning !== null ? (
            <p className="browser-auth-banner" role="alert">
              <span>{browserWarning}</span>
              <button type="button" className="quiet-button" onClick={() => setBrowserWarning(null)}>
                Dismiss
              </button>
            </p>
          ) : null}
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
                "Reconnecting automatically…"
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
          {updates && updateBanner ? (
            <UpdatesBanner
              updates={updates}
              snapshot={updateBanner}
              onDismiss={(version) => {
                dismissVersion(version);
                setDismissedUpdate(version);
              }}
              onOpenDialog={() => setDialog({ kind: "updates" })}
            />
          ) : null}
          {noticeWarnings.map((noticeWarning) => (
            <p key={noticeWarning.id} className="notice-warning" role="alert">
              <span className="banner-text">{noticeWarning.text}</span>
              <span className="banner-actions">
                <button
                  type="button"
                  className="quiet-button"
                  aria-label="Dismiss startup notice warning"
                  onClick={() => clearNoticeFailure(noticeWarning.id)}
                >
                  Dismiss
                </button>
              </span>
            </p>
          ))}
          <NoticesBanner items={noticeBanners} onAction={runNoticeAction} />
          <InboxBanner items={inboxItems} current={project} onOpen={openInboxOf} />
        </div>
      ) : null}

      {showQuotaRail && quota.status ? (
        <QuotaRail
          sources={quota.status.sources}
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
        folded={folds.projects}
        listHidden={folds.projects && !projectsPeek.open && !menu}
        rail={projectsPeek.rail}
        pending={projectActs.pending}
        canArchive={canArchive}
        canThreads={canThreads}
        tellsClosed={canRoutines}
        archivedOpen={archivedOpen}
        foldedParents={foldedParents}
        onArchivedOpen={setArchivedOpen}
        onToggleParentFold={toggleParentFold}
        onFold={() => foldPanel("projects")}
        onSelect={(slug) => {
          if (folds.projects) projectsPeek.dismiss();
          setProject(slug);
          setOpenTask(null);
          setDialog(null);
        }}
        onMenu={(slug, x, y) => setMenu({ kind: "thread", slug, x, y })}
        onParentMenu={(parent, section, x, y) => setMenu({ kind: "parent", parentKey: parent.key, section, x, y })}
        onAct={(slug, act) => void actOnProject(slug, act)}
        onRemove={(slug) => openRemoveSingle(slug, false)}
        onNewThread={(sourceSlug) => openThreadDialog("new", sourceSlug, false)}
      />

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
                  aria-valuenow={divider.disabled ? undefined : divider.value.now}
                  aria-valuemin={divider.disabled ? undefined : divider.value.min}
                  aria-valuemax={divider.disabled ? undefined : divider.value.max}
                  tabIndex={divider.disabled ? -1 : 0}
                  onPointerDown={divider.onPointerDown}
                  onPointerMove={divider.onPointerMove}
                  onPointerUp={divider.onPointerUp}
                  onPointerCancel={divider.onPointerCancel}
                  onKeyDown={divider.onKeyDown}
                />
              ) : null}
              {col.id === "counsel" && board ? (
                <CounselColumn
                  key={`${sessionScope}:${board.project.slug}:counsel`}
                  bridge={link}
                  project={board.project.slug}
                  paused={board.project.paused}
                  archived={Boolean(board.project.archived)}
                  counsels={counsels}
                  consensus={board.consensus}
                  canSearchConsensus={canSearchConsensus}
                  since={latched.since}
                  hostId={latched.hostId}
                  bootId={latched.bootId}
                  isRemote={isRemote}
                  lit={lit}
                  collapsed={col.collapsed}
                  autoRailed={col.autoRailed}
                  reveal={reveal}
                  onToggle={() => toggleWorkspaceColumn(col)}
                  onFocusColumn={() => setFocusedColumn("counsel")}
                  onLit={setLit}
                  onChanged={refresh}
                  recovery={recovery}
                />
              ) : col.id === "chief" && board ? (
                <ChiefColumn
                  key={`${sessionScope}:${board.project.slug}:chief`}
                  bridge={link}
                  project={board.project.slug}
                  paused={board.project.paused}
                  archived={Boolean(board.project.archived)}
                  chief={chief}
                  counsels={counsels}
                  since={latched.since}
                  hostId={latched.hostId}
                  bootId={latched.bootId}
                  isRemote={isRemote}
                  lit={chief !== null && lit === chief.name}
                  collapsed={col.collapsed}
                  autoRailed={col.autoRailed}
                  foldsTo={foldsTo(resolved, "chief")}
                  reveal={reveal}
                  onToggle={() => toggleWorkspaceColumn(col)}
                  onFocusColumn={() => setFocusedColumn("chief")}
                  onLit={() => chief && setLit(chief.name)}
                  onChanged={refresh}
                  recovery={recovery}
                />
              ) : col.id === "board" ? (
                <section
                  key="board"
                  className="workspace-col board-col"
                  data-column="board"
                  data-collapsed={boardCol?.collapsed ? "true" : undefined}
                  data-autorailed={boardCol?.autoRailed ? "true" : undefined}
                  data-peek={boardPeekAt?.side}
                  style={boardPeekAt ? ({ "--peek-width": `${boardPeekAt.width}px` } as CSSProperties) : undefined}
                  aria-label="Board"
                  // The keyboard in a peeked Board, or back on its rail as the peek ends, chooses
                  // no column: the others stay as wide as they are.
                  onFocusCapture={() => {
                    if (!boardPeek.open) setFocusedColumn("board");
                  }}
                  {...boardPeek.rail}
                >
                  <div className="panel-head col-head">
                    <h2 className="col-title">Board</h2>
                    {!boardCol?.collapsed && blockedCount > 0 ? (
                      <button type="button" className="quiet-button blocked-filter" aria-pressed={blockedOnly}
                        onClick={() => setBlockedFilter(blockedOnly ? null : filterScope)}>
                        Blocked {blockedCount}
                      </button>
                    ) : null}
                    {present.length > 1 && boardCol ? (
                      <FoldButton pressed={!boardCol.collapsed} what="Board" to={foldsTo(resolved, "board")} onClick={() => toggleWorkspaceColumn(boardCol)} />
                    ) : null}
                  </div>
                  {boardCol?.collapsed ? (
                    <button type="button" className="col-rail-label" onClick={() => toggleWorkspaceColumn(boardCol)} title="Expand Board">
                      Board
                      {board && !boardProblem ? <BoardRailLinks members={board.members} /> : null}
                      {board && !boardProblem ? <BoardRailAttention members={board.members} /> : null}
                      {board && !boardProblem ? <BoardRailReports members={board.members} /> : null}
                    </button>
                  ) : null}
                  <div className="col-body board" tabIndex={0} role="region" aria-label="Task board">
                    {boardProblem ? (
                      <Problem>{boardProblem}</Problem>
                    ) : board ? (
                      <BoardPage
                        bridge={link}
                        board={board}
                        sessionScope={sessionScope}
                        actions={{
                          shown,
                          onShowTerminal: showTerminal,
                          onHideTerminal: hideTerminal,
                          onOpenTask: (one) => setOpenTask(one.id),
                          onOpenStack: (title, tasks) => setDialog({ kind: "stack", title, tasks: tasks.map((one) => one.id) }),
                          onInbox: openInbox,
                          onChanged: refresh,
                          onSaid: setSaid,
                          approvals,
                          projectActs,
                          blockedOnly,
                          onTeamSettings: (editMember) => setDialog({ kind: "settings", slug: board.project.slug, fromMenu: false, editMember }),
                          logins: {
                            pending: browserAuth?.pendingLoginRequests ?? [],
                            hostLabel: activeMachineLabel,
                            state: browserAuth?.state,
                            activeLoginOrigin: browserAuth?.activeLoginOrigin,
                            sameUserNotice: browserAuth?.sameUserNotice,
                            onShowBrowser: showBrowserLogin,
                            onDone: completeBrowserLogin,
                            onDismiss: dismissLoginRequest,
                          },
                        }}
                      />
                    ) : (
                      <p className="board-empty">{project && state.kind === "connected" ? "Loading board…" : ""}</p>
                    )}
                  </div>
                </section>
              ) : null}
            </Fragment>
          );
        })}
        {board ? (
          <TerminalsColumn
            key={`${sessionScope}:${board.project.slug}:terminals`}
            bridge={link}
            board={board}
            shown={shown}
            workers={shownWorkers}
            open={hasShownTerminals}
            since={latched.since}
            hostId={latched.hostId}
            bootId={latched.bootId}
            isRemote={isRemote}
            lit={lit}
            collapsed={terminalsCol?.collapsed ?? false}
            autoRailed={terminalsCol?.autoRailed ?? false}
            reveal={reveal}
            onToggle={() => terminalsCol && toggleWorkspaceColumn(terminalsCol)}
            onFocusColumn={() => setFocusedColumn("terminals")}
            onLit={setLit}
            onHide={hideTerminal}
            onChanged={refresh}
            recovery={recovery}
          />
        ) : null}

        {board && task ? (
          <TaskDrawer
            key={`${board.project.slug}:${task.id}`}
            bridge={link}
            board={board}
            task={task}
            onShowTerminal={showTerminal}
            onSaid={setSaid}
            onClose={() => setOpenTask(null)}
            onChanged={refresh}
            onOpenTask={(id) => setOpenTask(id)}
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
      </main>

      {menu && menuProps ? (
        <ProjectMenu name={menuProps.name} at={menu} items={menuProps.items} onChoose={chosen} onClose={closeMenu} />
      ) : null}
      {dialog?.kind === "rename" && ofDialog ? (
        <RenameDialog
          bridge={link}
          project={ofDialog}
          workspace={Boolean(dialog.workspace)}
          isThread={!dialog.workspace && canThreads && hasSiblingThreads(projects ?? [], ofDialog)}
          onSaid={setSaid}
          onClose={() => closeDialog(dialog)}
        />
      ) : null}
      {dialog?.kind === "describe" && ofDialog ? <DescribeDialog bridge={link} project={ofDialog} onSaid={setSaid} onClose={() => closeDialog(dialog)} /> : null}
      {dialog?.kind === "thread" && ofThreadDialog ? (
        <ThreadDialog
          bridge={link}
          mode={dialog.mode}
          source={ofThreadDialog}
          sources={threadDialogSources}
          onStarted={(started, words) => {
            if (started.workspace !== undefined) {
              unfoldParentOf(String(started.workspace.id));
            }
            justStarted.current = started.slug;
            setProject(started.slug);
            setOpenTask(null);
            setSaid(words);
          }}
          onClose={() => closeDialog(dialog)}
        />
      ) : null}
      {dialog?.kind === "settings" && board && board.project.slug === dialog.slug ? (
        <ProjectSettingsDialog
          initialMember={dialog.editMember}
          bridge={link}
          board={board}
          projects={projects ?? []}
          host={connectedHost}
          hostLabel={activeMachineLabel}
          canContinueSessionId={canContinueSessionId}
          onChanged={refresh}
          onRemove={() => openRemoveSingle(board.project.slug, false, board.project)}
          onRenamed={(from, to) => {
            const slug = board.project.slug;
            setShownIn((was) => {
              const list = was[slug];
              if (!list || !list.includes(from)) return was;
              return { ...was, [slug]: list.map((item) => (item === from ? to : item)) };
            });
          }}
          onClose={() => closeDialog(dialog)}
        />
      ) : null}
      {dialog?.kind === "remove" && dialog.targets.length > 0 ? (
        <RemoveProjectDialog
          key={dialog.targets.map((one) => one.slug).join("\0")}
          bridge={link}
          targets={dialog.targets}
          parentName={dialog.parentName}
          projects={projects ?? []}
          canNativeSpecs={canNativeSpecs}
          onBusyChange={(busy) => {
            removeBusyRef.current = busy;
          }}
          onRemoved={(words, removedSlugs) => {
            const removed = removedSlugs ?? dialog.targets.map((one) => one.slug);
            setShownIn((was) => {
              if (!removed.some((slug) => slug in was)) return was;
              const next = { ...was };
              for (const slug of removed) delete next[slug];
              return next;
            });
            if (shownNow.current !== null && removed.includes(shownNow.current)) {
              const removedView =
                projectsNow.current?.find((one) => one.slug === shownNow.current) ??
                dialog.targets.find((one) => one.slug === shownNow.current);
              const preferredWsId =
                removedView?.workspace?.id ??
                (shownWorkspaceRef.current.scope === sessionScope ? shownWorkspaceRef.current.workspaceId : null);
              const remaining = (projectsNow.current ?? []).filter((one) => !removed.includes(one.slug));
              setProject(projectToShow(remaining, null, null, preferredWsId));
              setOpenTask(null);
            }
            setSaid(words);
            refresh();
          }}
          onClose={() => closeDialog(dialog)}
        />
      ) : null}
      {dialog?.kind === "newProject" ? (
        <NewProjectDialog
          bridge={link}
          existingProjects={projects ?? []}
          chooseFolder={isRemote ? undefined : chooseFolder}
          host={connectedHost}
          isRemote={isRemote}
          hostLabel={activeMachineLabel}
          canContinueSessionId={canContinueSessionId}
          onStarted={(started, words) => {
            justStarted.current = started.slug;
            setProject(started.slug);
            setOpenTask(null);
            setSaid(words);
          }}
          onClose={() => closeDialog(dialog)}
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
          onClose={() => closeDialog(dialog)}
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
          // The machine removed is the one the window is on: removing it leaves it, as a switch does.
          onRemove={(machineId) => leaveMachine(() => machines.remove(machineId))}
          onPauseReconnect={() => link.pauseReconnect?.()}
          onResumeReconnect={() => link.resumeReconnect?.()}
          onClose={() => closeDialog(dialog)}
        />
      ) : null}
      {updates && dialog?.kind === "updates" ? (
        <UpdatesDialog updates={updates} snapshot={updateSnapshot} link={link} onSnapshot={setUpdateSnapshot} onClose={() => closeDialog(dialog)} />
      ) : null}
      {notices && modalNotices.length > 0 && !noticesClosed && !dialog && !inboxShown && !browserViewerOpen ? (
        <StartupNoticesDialog
          items={modalNotices}
          onAction={runNoticeAction}
          onClose={() => setNoticesClosed(true)}
        />
      ) : null}

      {inboxShown ? (
        <InboxDialog
          bridge={link}
          shown={inboxShown}
          board={board && board.project.slug === inboxShown.project ? board : null}
          canDismiss={canDismissQuestion}
          approvals={approvals}
          // Only the shown inbox's project's: another project's board may be loaded meanwhile.
          pendingApprovals={board && board.project.slug === inboxShown.project ? (board.pendingApprovals ?? []) : []}
          onSaid={setSaid}
          onShowTerminal={showTerminal}
          onOpenTask={(taskId) => setOpenTask(taskId)}
          onOpenReport={canRoutines ? (round) => setDialog({ kind: "routines", initialRound: round }) : undefined}
          onOpenRoutine={canRoutines ? (id) => setDialog({ kind: "routines", initialRoutineId: id }) : undefined}
          onClose={() => inboxRead.current?.shut()}
          onChanged={refresh}
        />
      ) : null}
      {board && dialog?.kind === "teamInbox" ? (
        <TeamInboxDialog
          key={`${board.project.slug}:${dialog.taskId ?? ""}`}
          bridge={link}
          board={board}
          initialTaskId={dialog.taskId}
          onOpenTask={(taskId) => {
            closeDialog(dialog);
            setOpenTask(taskId);
          }}
          onClose={() => closeDialog(dialog)}
        />
      ) : null}
      {board && dialog?.kind === "specs" ? (
        <SpecsDialog
          bridge={link}
          projectSlug={board.project.slug}
          projectName={saidOf(board.project)}
          archived={Boolean(board.project.archived)}
          onChanged={refresh}
          onClose={() => closeDialog(dialog)}
        />
      ) : null}
      {board && dialog?.kind === "memory" ? (
        <ProjectMemoryDialog
          key={board.project.slug}
          bridge={link}
          projectSlug={board.project.slug}
          projectName={saidOf(board.project)}
          archived={Boolean(board.project.archived)}
          change={board.change}
          onClose={() => closeDialog(dialog)}
        />
      ) : null}
      {board && canRoutines && dialog?.kind === "routines" ? (
        <RoutinesDialog
          key={`${board.project.slug}:${dialog.initialRound ?? ""}:${dialog.initialRoutineId ?? ""}`}
          bridge={link}
          project={board.project}
          projects={projects ?? []}
          members={board.members}
          change={board.change}
          canHostCapabilities={canHostCapabilities}
          canOnDemand={canOnDemandRoutines}
          initialRound={dialog.initialRound}
          initialRoutineId={dialog.initialRoutineId}
          onClose={() => closeDialog(dialog)}
        />
      ) : null}
      {browserViewerOpen && browserReach !== null && browserAuth?.state === "awaitingLogin" && browserAuth.interactiveViewerAvailable ? (
        <BrowserViewerModal
          key={browserReach}
          bridge={link}
          hostLabel={activeMachineLabel}
          onClose={() => setBrowserViewerOpen(false)}
          onStopped={() => {
            if (browserReachNow.current === browserReach) {
              refreshBrowserAuth(browserReach);
            }
          }}
        />
      ) : null}
      {dialog?.kind === "appSettings" ? (
        <AppSettingsDialog
          // Another machine, or the same one connected to anew: its own settings, read afresh.
          key={connection}
          bridge={link}
          hostLabel={activeMachineLabel}
          isRemote={isRemote}
          connected={state.kind === "connected"}
          host={connectedHost}
          browserReach={browserReach}
          browserAuth={browserAuth}
          onBrowserAuth={tellBrowserAuth}
          quota={quota}
          initialQuotaScope={dialog.quotaScope}
          initialSection={dialog.section}
          onOpenMachineSettings={machines ? () => setDialog({ kind: "machineSettings" }) : undefined}
          onSaid={setSaid}
          // A save here may be of Computer Use: its control in the command bar goes by what the host answered, at once.
          onCapabilitiesView={(view) => setComputerUseMode(view.settings.computerUse)}
          onClose={() => {
            closeDialog(dialog);
            refresh();
          }}
        />
      ) : null}
      {board && dialog?.kind === "stack" ? (
        <StackDialog
          title={dialog.title}
          tasks={openStack}
          members={board.members}
          onOpen={(one) => {
            closeDialog(dialog);
            setOpenTask(one.id);
          }}
          onClose={() => closeDialog(dialog)}
        />
      ) : null}
    </div>
  );
}
