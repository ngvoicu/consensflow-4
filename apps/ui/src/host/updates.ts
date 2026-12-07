// The window's own updater (`UPD-12`..`UPD-19`): what the desktop shell's `updates_*` commands
// answer and its `updates://*` events carry, and a few helpers the Updates UI shares.
// The shapes follow `apps/desktop/src/updates/{manager,install_kind,handoff}.rs` and
// `crates/cf-host/src/updater.rs` as serde writes them.

import type { UpdateBlocker } from "../bindings/UpdateBlocker";

export type UpdateChannel = "alpha" | "stable";

/** How the running window was installed (`install_kind.rs`). */
export type InstallKind =
  | { kind: "macAppWritable"; bundlePath: string }
  | { kind: "macAppReadOnlyOrTranslocated"; bundlePath: string | null; reason: string }
  | { kind: "winMsixStore"; packageFullName: string | null }
  | { kind: "winNsisInstalled"; installDir: string }
  | { kind: "winPortableExe"; extractDir: string; launcherExe: string | null }
  | { kind: "winPortableZip"; appDir: string }
  | { kind: "devOrCandidate"; reason: string };

/** Whether the local host can stay running across the window's update. */
export type HostCompatibilityView =
  | { kind: "compatible"; negotiated: number }
  | { kind: "requiresHostRestart"; runningMin: number; runningMax: number; updateMin: number; updateMax: number }
  | { kind: "unknown" };

export interface OsTooOldInfo {
  requiredOs: string;
  currentOs: string;
}

export type UpdatePhase =
  | { kind: "idle"; upToDateVersion: string | null }
  | { kind: "noReleaseYet" }
  | { kind: "checking" }
  | {
      kind: "available";
      version: string;
      pubDate: string;
      notes: string;
      pageUrl: string;
      targetSize: number | null;
      inApp: boolean;
      manualReason: string | null;
      osTooOld: OsTooOldInfo | null;
      hostCompatibility: HostCompatibilityView;
    }
  | {
      kind: "downloading";
      version: string;
      pubDate: string;
      notes: string;
      pageUrl: string;
      receivedBytes: number;
      totalBytes: number;
      hostCompatibility: HostCompatibilityView;
    }
  | {
      kind: "ready";
      version: string;
      pubDate: string;
      notes: string;
      pageUrl: string;
      filePath: string;
      fileSize: number;
      sha256: string;
      hostCompatibility: HostCompatibilityView;
      installError: string | null;
    }
  | { kind: "installing"; version: string; message: string }
  | { kind: "swapped"; version: string; message: string }
  | { kind: "error"; message: string; pageUrl: string | null };

export type UpdatePhaseKind = UpdatePhase["kind"];

/** The one-time macOS Local Network notice (`local_network.rs`). */
export interface LocalNetworkNotice {
  version: string;
  title: string;
  body: string;
  settingsUrl: string;
  manualPath: string;
}

/** Everything the pages show about updates. */
export interface UpdateSnapshot {
  installKind: InstallKind;
  currentVersion: string;
  channel: UpdateChannel;
  /** Set while `updates.json` could not be read; left on disk until the person chooses. */
  preferenceProblem: string | null;
  pollingEnabled: boolean;
  /**
   * Whether the pages check by themselves on a timer. Absent from shells before `UPD-19`
   * (taken as `true`); `false` in test builds, which ask for every check themselves.
   */
  autoPoll?: boolean;
  inAppSupported: boolean;
  localNetworkNotice: LocalNetworkNotice | null;
  lastCheckedMs: number | null;
  backoffUntilMs: number | null;
  /** Sticky once the app has been replaced. */
  swapped: boolean;
  phase: UpdatePhase;
}

/**
 * The host's own update plan (`cf_host::updater::UpdatePlan`). Its variant names are
 * camelCase, its fields snake_case: serde's `rename_all` on a tagged enum renames only the
 * variants.
 */
export type UpdatePlan =
  | { kind: "upToDate"; version: string }
  | {
      kind: "compatibleUpdate";
      running_version: string;
      wanted_version: string;
      active_turns: number;
      ready_to_activate_now: boolean;
    }
  | {
      kind: "incompatible";
      installed_version: string | null;
      running_version: string;
      wanted_version: string;
      running_min_protocol: number;
      running_max_protocol: number;
      wanted_min_protocol: number;
      wanted_max_protocol: number;
    };

/** What the local host says a restart of it would cut now (`UPD-17`). */
export interface LocalUpdateReadiness {
  /** The host advertises `"update-readiness"`; one from before it does not, and is not asked. */
  supported: boolean;
  /** Why the host's answer is not known, when it was asked and gave none. */
  error: string | null;
  activeTurns: number;
  blockers: UpdateBlocker[];
  openProjects: string[];
}

/** The local host as the updater sees it (`handoff.rs`). */
export interface LocalHostReadinessView {
  running: boolean;
  hostVersion: string | null;
  minProtocol: number | null;
  maxProtocol: number | null;
  wantedVersion: string;
  plan: UpdatePlan | null;
  readiness: LocalUpdateReadiness;
}

/** What resuming the projects paused for an update said (`handoff.rs`). */
export interface ResumeNoticeView {
  resumed: string[];
  failed: Array<{ slug: string; reason: string }>;
  warning: string | null;
  /** The notice in a sentence or two, as the window says it. */
  text: string;
}

/** The desktop shell's updater, as the pages ask for it. */
export interface UpdatesApi {
  snapshot(): Promise<UpdateSnapshot>;
  /** Looks at the chosen channel's feed; `force` when the person asked. */
  check(force: boolean): Promise<UpdateSnapshot>;
  setChannel(channel: UpdateChannel): Promise<UpdateSnapshot>;
  /** Keeps the channel of an `updates.json` that could not be read, writing a good one. */
  keepChannel(): Promise<UpdateSnapshot>;
  download(): Promise<UpdateSnapshot>;
  /** Installs the `Ready` file; `restartHost` asks Windows' setup to restart the local host too. */
  install(restartHost?: boolean): Promise<UpdateSnapshot>;
  /** Pauses the local host's open projects, stops it, then installs and relaunches. */
  pauseAndInstall(): Promise<UpdateSnapshot>;
  readiness(): Promise<LocalHostReadinessView>;
  /** What resuming the paused projects said, once; `null` when there is nothing (left). */
  takeResumeNotice(): Promise<ResumeNoticeView | null>;
  /** Opens the release page of `version` (or of the one on offer); the shell builds the address. */
  openPage(version?: string): Promise<void>;
  openLocalNetworkSettings(): Promise<void>;
  dismissLocalNetworkNotice(): Promise<UpdateSnapshot>;
  /** Every changed snapshot; returns the unsubscribe. */
  onChanged(listener: (snapshot: UpdateSnapshot) => void): () => void;
  /** The native menu's "Check for Updates…"; returns the unsubscribe. */
  onOpenDialog(listener: () => void): () => void;
  onResumeNotice(listener: (notice: ResumeNoticeView) => void): () => void;
}

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

/** `1536` → `"1.5 KB"`; whole bytes under a kilobyte. */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) {
    return "0 B";
  }
  if (bytes < 1024) {
    return `${Math.round(bytes)} B`;
  }
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 100 ? value.toFixed(0) : value.toFixed(1)} ${units[unit]}`;
}

/** A feed's `pubDate` as a date to read, or the text as given when it is not a date. */
export function formatPubDate(pubDate: string): string {
  const when = new Date(pubDate);
  if (Number.isNaN(when.getTime())) {
    return pubDate;
  }
  return when.toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

const DISMISSED_KEY = "cf4.updates.dismissedVersion";

/** Whether the person dismissed the banner for `version` in this window's session. */
export function isVersionDismissed(version: string): boolean {
  try {
    return window.sessionStorage.getItem(DISMISSED_KEY) === version;
  } catch {
    return false;
  }
}

/** Hides the banner for `version` until the window is opened again. */
export function dismissVersion(version: string): void {
  try {
    window.sessionStorage.setItem(DISMISSED_KEY, version);
  } catch {
    // Storage refused (private mode, tests): the banner is hidden for this render only.
  }
}

export function channelName(channel: UpdateChannel): string {
  return channel === "alpha" ? "Alpha" : "Stable";
}

/** The version a phase is about, when it is about one. */
export function phaseVersion(phase: UpdatePhase): string | null {
  switch (phase.kind) {
    case "available":
    case "downloading":
    case "ready":
    case "installing":
    case "swapped":
      return phase.version;
    default:
      return null;
  }
}

/** Whether the window looks for updates at all: the Store and dev builds do not. */
export function updatesManagedElsewhere(kind: InstallKind): boolean {
  return kind.kind === "winMsixStore" || kind.kind === "devOrCandidate";
}

/** The status dot on the command bar's Updates button, or `null` for none. */
export type UpdateBadge = "available" | "ready" | "error" | "notice";

export function updateBadge(snapshot: UpdateSnapshot | null): UpdateBadge | null {
  if (!snapshot) {
    return null;
  }
  const phase = snapshot.phase.kind;
  if (phase === "ready" || phase === "swapped" || snapshot.swapped) {
    return "ready";
  }
  if (snapshot.preferenceProblem !== null) {
    return "error";
  }
  if (phase === "available" || phase === "downloading") {
    return "available";
  }
  if (snapshot.localNetworkNotice !== null) {
    return "notice";
  }
  return null;
}

/** Words for a badge, for a screen reader and a tooltip. */
export function updateBadgeLabel(badge: UpdateBadge | null): string | null {
  switch (badge) {
    case "available":
      return "update available";
    case "ready":
      return "update ready";
    case "error":
      return "update settings need attention";
    case "notice":
      return "notice";
    default:
      return null;
  }
}

/** An error thrown by a Tauri command (a string) or anything else, in words. */
export function errorText(error: unknown): string {
  if (error instanceof Error) {
    return error.message;
  }
  return typeof error === "string" ? error : String(error);
}

/** First quiet check after the window starts. */
export const FIRST_QUIET_CHECK_MS = 10_000;
/** Between quiet checks, before jitter. */
export const QUIET_CHECK_INTERVAL_MS = 6 * 60 * 60 * 1000;
const MAX_TIMER_MS = 2_147_483_647;

/**
 * When the next quiet check is due, in milliseconds from `now`: the interval with ±10%
 * jitter, or later when the feed asked to be left alone until `backoffUntilMs`.
 */
export function nextQuietDelay(now: number, backoffUntilMs: number | null, random: () => number = Math.random): number {
  const jittered = Math.round(QUIET_CHECK_INTERVAL_MS * (0.9 + random() * 0.2));
  const delay = backoffUntilMs !== null && backoffUntilMs - now > jittered ? backoffUntilMs - now : jittered;
  // A timer cannot wait longer than 2^31 - 1 ms (about 24.8 days); it would fire at once.
  return Math.min(delay, MAX_TIMER_MS);
}
