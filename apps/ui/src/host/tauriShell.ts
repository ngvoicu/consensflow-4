// The desktop shell's Tauri commands: active host transport, folder picker, and multi-machine control (`RM-13`).

import { Channel, invoke } from "@tauri-apps/api/core";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { ShellCalls } from "./link";
import type {
  BootstrapProgress,
  InstallMachineOutcome,
  LocalHostRestartOutcome,
  LocalHostStatus,
  MachineProfile,
  MachinesApi,
  MachinesState,
  RemoteProbe,
  UpdateHostOutcome,
} from "./machines";

type Message = Parameters<Parameters<ShellCalls["connect"]>[0]>[0];

export const tauriShell: ShellCalls = {
  async connect(onMessage) {
    // A channel hands its messages over in the order they were sent.
    const events = new Channel<Message>();
    events.onmessage = onMessage;
    return invoke<HostResponse>("host_connect", { events });
  },
  request(request: HostRequest) {
    return invoke<HostResponse>("host_request", { request });
  },
};

export const tauriMachines: MachinesApi = {
  list() {
    return invoke<MachinesState>("machines_list");
  },
  select(machineId) {
    return invoke<MachinesState>("machine_select", { machineId });
  },
  probe(sshTarget, askpassReply) {
    return invoke<RemoteProbe>("machine_add_probe", {
      sshTarget,
      askpassReply: askpassReply ?? null,
    });
  },
  install(args, onProgress) {
    const progress = new Channel<BootstrapProgress>();
    progress.onmessage = onProgress;
    return invoke<InstallMachineOutcome>("machine_add_install", {
      label: args.label,
      sshTarget: args.sshTarget,
      runMode: args.runMode,
      askpassReply: args.askpassReply ?? null,
      remoteHome: null,
      registerService: null,
      progress,
    });
  },
  registerExisting(args) {
    return invoke<MachineProfile>("machine_register_existing", {
      label: args.label,
      sshTarget: args.sshTarget,
      runMode: args.runMode,
      remoteCf4: args.remoteCf4 ?? null,
      probe: args.probe ?? null,
    });
  },
  remove(machineId) {
    return invoke<MachinesState>("machine_remove", { machineId });
  },
  updateHost(machineId, activateNow, askpassReply) {
    return invoke<UpdateHostOutcome>("machine_update_host", {
      machineId,
      activateNow,
      askpassReply: askpassReply ?? null,
    });
  },
  changeRunMode(machineId, runMode, askpassReply) {
    return invoke<MachineProfile>("machine_change_run_mode", {
      machineId,
      runMode,
      askpassReply: askpassReply ?? null,
    });
  },
  localHostStatus() {
    return invoke<LocalHostStatus>("local_host_status");
  },
  localHostStop() {
    return invoke<boolean>("local_host_stop");
  },
  localHostRestart(resumeProjects) {
    return invoke<LocalHostRestartOutcome>("local_host_restart", { resumeProjects: resumeProjects ?? true });
  },
};

/** Whether these pages run inside the desktop shell, and not in a plain browser. */
export function insideTheShell(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/**
 * Asks the person for a folder with the system's own dialog. The answer is the folder's
 * path, or nothing when they chose none.
 */
export function chooseFolder(): Promise<string | null> {
  return invoke<string | null>("choose_folder").catch(() => null);
}

/**
 * Opens a validated `http:` or `https:` URL in the person's default browser.
 * In the desktop shell, asks the Tauri `open_link` command (since WKWebView/WebView2 ignore
 * `target="_blank"` by default); in a plain browser, opens a new tab with `noopener,noreferrer`.
 * Returns `null` on success, or an error message if refused.
 */
export async function openExternalLink(url: string): Promise<string | null> {
  const trimmed = url.trim();
  if (trimmed.length > 2048 || [...trimmed].some((char) => char.charCodeAt(0) < 32 || char.charCodeAt(0) === 127)) {
    return "That web address cannot be opened.";
  }
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return "That is not a valid web address.";
  }
  if ((parsed.protocol !== "http:" && parsed.protocol !== "https:") || !parsed.hostname) {
    return `Only http and https addresses can be opened, not ${parsed.protocol}`;
  }
  if (insideTheShell()) {
    try {
      await invoke<void>("open_link", { url: parsed.href });
      return null;
    } catch (error) {
      return error instanceof Error ? error.message : String(error);
    }
  }
  window.open(parsed.href, "_blank", "noopener,noreferrer");
  return null;
}
