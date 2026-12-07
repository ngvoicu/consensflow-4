// Multi-machine registry and SSH lifecycle API between the React UI and the desktop shell (`RM-13`, `RM-14`).

import type { HarnessView } from "../bindings/HarnessView";

export type MachineRunMode = "user" | "boot";

export interface MachineProfile {
  id: string;
  label: string;
  sshTarget: string;
  remoteHome?: string | null;
  remoteCf4?: string | null;
  runMode: MachineRunMode;
  lastHostId?: string | null;
  lastOs?: string | null;
  lastArch?: string | null;
  lastSeenMs?: number | null;
}

export interface MachinesState {
  activeMachineId: string;
  connectionGen: number;
  appVersion: string;
  minProtocol: number;
  maxProtocol: number;
  machines: MachineProfile[];
}

export interface RemoteProbe {
  os: string;
  arch: string;
  target: string | null;
  shell: "posixSh" | "powerShell" | "cmdExe";
  remoteHome: string;
  installedReleases: string[];
  currentRelease: string | null;
}

export type BootstrapProgress =
  | { stage: "probed"; probe: RemoteProbe }
  | { stage: "installed"; version: string; target: string; release_dir: string }
  | { stage: "running"; mode: MachineRunMode; detail: string }
  | { stage: "boardReady"; host_id: string; boot_id: string; host_version: string; projects_count: number }
  | { stage: "harnessesReady"; harnesses: HarnessView[] };

export interface BootstrapReport {
  probe: RemoteProbe;
  installedVersion: string;
  hostId: string;
  bootId: string;
  hostVersion: string;
  projectsCount: number;
  harnesses: HarnessView[];
}

export interface InstallMachineOutcome {
  profile: MachineProfile;
  report: BootstrapReport;
}

export interface UpdateHostOutcome {
  machineId: string;
  stagedDir: string | null;
  activatedVersion: string | null;
  bootId: string | null;
}

export interface LocalHostStatus {
  running: boolean;
  pid: number | null;
  version: string | null;
}

/** What "Restart local host" did: whether a host was stopped, and the projects it paused. */
export interface LocalHostRestartOutcome {
  stopped: boolean;
  /** Resumed, in their saved conversations, by the next local host the window connects to. */
  pausedProjects: string[];
  /** What the person should know, e.g. a host whose projects could not be listed. */
  note?: string | null;
}

export interface MachinesApi {
  list(): Promise<MachinesState>;
  select(machineId: string): Promise<MachinesState>;
  probe(sshTarget: string, askpassReply?: string): Promise<RemoteProbe>;
  install(
    args: { label: string; sshTarget: string; runMode: MachineRunMode; askpassReply?: string | undefined },
    onProgress: (step: BootstrapProgress) => void,
  ): Promise<InstallMachineOutcome>;
  registerExisting(args: {
    label: string;
    sshTarget: string;
    runMode: MachineRunMode;
    remoteCf4?: string | undefined;
    probe?: RemoteProbe | undefined;
  }): Promise<MachineProfile>;
  remove(machineId: string): Promise<MachinesState>;
  updateHost(machineId: string, activateNow: boolean, askpassReply?: string): Promise<UpdateHostOutcome>;
  changeRunMode(machineId: string, runMode: MachineRunMode, askpassReply?: string): Promise<MachineProfile>;
  localHostStatus(): Promise<LocalHostStatus>;
  localHostStop(): Promise<boolean>;
  /**
   * Stops the local host so the window's next connection starts the version it ships. With
   * `resumeProjects` (default `true`) its open projects are paused first and resumed by it.
   */
  localHostRestart?(resumeProjects?: boolean): Promise<LocalHostRestartOutcome>;
}

/** Formats a normalized host OS string into a clean user-facing badge label. */
export function osBadge(os: string | null | undefined): string {
  const norm = (os ?? "").toLowerCase();
  if (norm === "macos" || norm === "darwin") return "macOS";
  if (norm === "windows") return "Windows";
  if (norm === "linux") return "Linux";
  return norm ? norm : "";
}

/** Detects whether an SSH error string indicates an interactive host-key or passphrase prompt. */
export function needsSshPrompt(errorText: string): "hostKey" | "passphrase" | null {
  const lower = errorText.toLowerCase();
  if (
    lower.includes("host key") ||
    lower.includes("fingerprint") ||
    lower.includes("ssh-host-key-unknown") ||
    lower.includes("authenticity of host")
  ) {
    return "hostKey";
  }
  if (
    lower.includes("passphrase") ||
    lower.includes("permission denied") ||
    lower.includes("ssh-auth-required") ||
    lower.includes("authentication failed")
  ) {
    return "passphrase";
  }
  return null;
}
