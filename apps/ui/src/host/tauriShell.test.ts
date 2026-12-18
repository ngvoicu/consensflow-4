// What the desktop shell is asked for a request to the host: the request, and the connection of
// the shell's it was made for, which the shell refuses on any other. Desktop control that names no
// connection is never handed to the shell at all.

import { beforeEach, describe, expect, it, vi } from "vitest";
import type { HostRequest } from "../bindings/HostRequest";

const invoke = vi.hoisted(() => vi.fn(async () => ({ kind: "ok" })));
vi.mock("@tauri-apps/api/core", () => ({ invoke, Channel: class {} }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

import { tauriShell } from "./tauriShell";

const PINNED = { expected_host_id: "h-1", expected_boot_id: "b-1" };
const STOP: HostRequest = { op: "desktopLeaseForceStop", ...PINNED };
const STATUS: HostRequest = { op: "desktopLeaseStatus" };

describe("a request through the desktop shell", () => {
  beforeEach(() => invoke.mockClear());

  it("names the connection it was made for, as the shell's `host_request` takes it", async () => {
    expect(await tauriShell.request(STOP, 7)).toEqual({ kind: "ok" });
    expect(invoke).toHaveBeenCalledExactlyOnceWith("host_request", { request: STOP, expectedConnectionGen: 7 });
  });

  it("names none where it was made for no connection: the shell then checks none", async () => {
    await tauriShell.request(STATUS);
    expect(invoke).toHaveBeenCalledExactlyOnceWith("host_request", { request: STATUS, expectedConnectionGen: null });
  });

  it.each<HostRequest>([{ op: "desktopSuperviseArm", ...PINNED, ttl_ms: 3000 }, { op: "desktopSuperviseRenew", ...PINNED, ttl_ms: 3000 }, STOP])(
    "is refused here, and the shell never asked, where it is desktop control that names no connection: $op",
    async (control) => {
      await expect(tauriShell.request(control)).rejects.toThrow("desktop control must name the connection it is meant for; it was not sent");
      expect(invoke).not.toHaveBeenCalled();
      // The same control, made for a connection, goes to the shell with it.
      await tauriShell.request(control, 3);
      expect(invoke).toHaveBeenCalledExactlyOnceWith("host_request", { request: control, expectedConnectionGen: 3 });
    },
  );
});
