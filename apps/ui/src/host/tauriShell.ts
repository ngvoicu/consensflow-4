// The desktop shell's three commands, as the link calls them.

import { Channel, invoke } from "@tauri-apps/api/core";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { ShellCalls } from "./link";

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
