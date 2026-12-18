// How the window reaches the host. In the app this is the desktop shell's own connection to
// the host's socket; in a test it is whatever the test hands in.

import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";

export interface Bridge {
  /**
   * One request, one answer. Rejects when the host could not be reached. Where
   * `expectedConnectionGen` is given, the request is for that connection of the shell's only (its
   * `connectionGen`): the shell sends it on no other. Desktop control (Arm, Renew, Stop) always
   * names one where a shell is there: the shell sends none that does not.
   */
  request(request: HostRequest, expectedConnectionGen?: number): Promise<HostResponse>;
  /**
   * Calls `listener` with each thing the host says by itself, in the order the host said
   * them. Returns what ends it.
   */
  onEvent(listener: (event: HostEvent) => void): () => void;
}

/** Bytes as the host's requests carry them. */
export function toBase64(bytes: Uint8Array): string {
  let binary = "";
  const step = 0x8000;
  for (let at = 0; at < bytes.length; at += step) {
    binary += String.fromCharCode(...bytes.subarray(at, at + step));
  }
  return btoa(binary);
}

export function fromBase64(text: string): Uint8Array {
  const binary = atob(text);
  const bytes = new Uint8Array(binary.length);
  for (let at = 0; at < binary.length; at += 1) {
    bytes[at] = binary.charCodeAt(at);
  }
  return bytes;
}
