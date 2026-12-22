// The desktop shell's Tauri commands: active host transport, folder picker, and multi-machine control (`RM-13`).

import { Channel, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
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
import type { NoticesApi, NoticesSnapshot } from "./notices";
import type { LocalHostReadinessView, ResumeNoticeView, UpdateSnapshot, UpdatesApi } from "./updates";

type Message = Parameters<Parameters<ShellCalls["connect"]>[0]>[0];

/** Desktop control: what acts on a machine's desktop, and so goes out on the connection it names only. */
const DESKTOP_CONTROLS: ReadonlySet<HostRequest["op"]> = new Set(["desktopSuperviseArm", "desktopSuperviseRenew", "desktopLeaseForceStop"]);

export const tauriShell: ShellCalls = {
  async connect(onMessage) {
    // A channel hands its messages over in the order they were sent.
    const events = new Channel<Message>();
    events.onmessage = onMessage;
    return invoke<HostResponse>("host_connect", { events });
  },
  request(request: HostRequest, expectedConnectionGen?: number) {
    if (expectedConnectionGen === undefined && DESKTOP_CONTROLS.has(request.op)) {
      // As the shell refuses it too: never on whichever connection the shell happens to be on.
      return Promise.reject(new Error("desktop control must name the connection it is meant for; it was not sent"));
    }
    // With none named, the shell holds any other request to no connection but the one it is on.
    return invoke<HostResponse>("host_request", { request, expectedConnectionGen: expectedConnectionGen ?? null });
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

/**
 * Listens to a shell event; the answer stops listening at once, even before Tauri's own
 * `listen` has resolved (the listener is then dropped as soon as it does, and hears nothing).
 */
function subscribe<T>(event: string, onPayload: (payload: T) => void): () => void {
  let stopped = false;
  let unlisten: UnlistenFn | null = null;
  listen<T>(event, (heard) => {
    if (!stopped) {
      onPayload(heard.payload);
    }
  })
    .then((stop) => {
      if (stopped) {
        stop();
      } else {
        unlisten = stop;
      }
    })
    .catch(() => undefined);
  return () => {
    if (stopped) {
      return;
    }
    stopped = true;
    unlisten?.();
    unlisten = null;
  };
}

export const noticesApi: NoticesApi = {
  snapshot() {
    return invoke<NoticesSnapshot>("notices_snapshot");
  },
  dismiss(id, forever) {
    return invoke<NoticesSnapshot>("notices_dismiss", { id, forever });
  },
  runAction(id, action) {
    return invoke<NoticesSnapshot>("notices_run_action", { id, action });
  },
  onChanged(listener) {
    return listen<NoticesSnapshot>("notices://changed", ({ payload }) => listener(payload));
  },
};

/** The window's own updater (`UPD-12`..`UPD-19`). */
export const tauriUpdates: UpdatesApi = {
  snapshot() {
    return invoke<UpdateSnapshot>("updates_snapshot");
  },
  check(force) {
    return invoke<UpdateSnapshot>("updates_check", { force });
  },
  setChannel(channel) {
    return invoke<UpdateSnapshot>("updates_set_channel", { channel });
  },
  keepChannel() {
    return invoke<UpdateSnapshot>("updates_keep_channel");
  },
  download() {
    return invoke<UpdateSnapshot>("updates_download");
  },
  install(restartHost) {
    return invoke<UpdateSnapshot>("updates_install", { restartHost: restartHost ?? null });
  },
  pauseAndInstall() {
    return invoke<UpdateSnapshot>("updates_pause_and_install");
  },
  readiness() {
    return invoke<LocalHostReadinessView>("updates_readiness");
  },
  takeResumeNotice() {
    return invoke<ResumeNoticeView | null>("updates_take_resume_notice");
  },
  openPage(version) {
    return invoke<void>("updates_open_page", { version: version ?? null });
  },
  onChanged(listener) {
    return subscribe<UpdateSnapshot>("updates://changed", listener);
  },
  onOpenDialog(listener) {
    return subscribe<unknown>("updates://open-dialog", () => listener());
  },
  onResumeNotice(listener) {
    return subscribe<ResumeNoticeView>("updates://resume-notice", listener);
  },
};

/** Whether these pages run inside the desktop shell, and not in a plain browser. */
export function insideTheShell(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/**
 * Registers ConsensFlow 4 with macOS desktop-control permissions and opens Privacy & Security
 * in System Settings on this Mac. Only called on explicit user click for the local host.
 */
export function openDesktopControlSettings(): Promise<void> {
  return invoke<void>("desktop_open_control_permission_settings");
}

/**
 * Registers ConsensFlow 4 with macOS Screen Recording permissions and opens Screen & System Audio
 * Recording in System Settings on this Mac. Only called on explicit user click for the local host.
 */
export function openScreenRecordingSettings(): Promise<void> {
  return invoke<void>("desktop_open_screen_recording_settings");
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
