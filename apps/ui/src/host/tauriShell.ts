// The desktop shell's Tauri commands: active host transport, folder picker, and multi-machine control (`RM-13`).

import { Channel, invoke } from "@tauri-apps/api/core";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { ShellCalls } from "./link";
import type {
  BootstrapProgress,
  InstallMachineOutcome,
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
