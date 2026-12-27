// @vitest-environment jsdom
// Targeted RM-14 UI tests: MachineSwitcher status badges, AddMachineDialog 4-stage SSH wizard,
// MachineSettingsDialog updates/login/removal, and App machine-switch state isolation.

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { Link, LinkState } from "../host/link";
import type { BootstrapProgress, MachineProfile, MachinesApi, MachinesState } from "../host/machines";
import { App } from "./App";
import { AddMachineDialog } from "./dialogs/AddMachineDialog";
import { MachineSettingsDialog } from "./dialogs/MachineSettingsDialog";
import { deriveMachineStatus, MachineSwitcher } from "./MachineSwitcher";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};
window.matchMedia ??= (() =>
  ({
    matches: false,
    media: "",
    onchange: null,
    addListener: () => undefined,
    removeListener: () => undefined,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
    dispatchEvent: () => false,
  }) as MediaQueryList);
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

const zeewin2: MachineProfile = {
  id: "zeewin2",
  label: "Windows Box",
  sshTarget: "gab@zeewin2",
  runMode: "user",
  lastHostId: "host-win-1",
  lastOs: "windows",
  lastArch: "x86_64",
  lastSeenMs: Date.now() - 5000,
};

function stubMachines(overrides: Partial<MachinesApi> = {}): MachinesApi {
  let state: MachinesState = {
    activeMachineId: "local",
    connectionGen: 1,
    appVersion: "4.0.0-alpha.2",
    minProtocol: 15,
    maxProtocol: 15,
    machines: [zeewin2],
  };
  return {
    list: async () => state,
    select: async (machineId) => {
      state = { ...state, activeMachineId: machineId, connectionGen: state.connectionGen + 1 };
      return state;
    },
    probe: async () => ({
      os: "windows",
      arch: "x86_64",
      target: "windows-x64",
      shell: "cmdExe",
      remoteHome: "C:\\Users\\gab",
      installedReleases: [],
      currentRelease: null,
    }),
    install: async (_args, onProgress) => {
      const steps: BootstrapProgress[] = [
        { stage: "installed", version: "4.0.0-alpha.2", target: "windows-x64", release_dir: "C:\\Users\\gab\\.consensflow4\\releases\\4.0.0-alpha.2" },
        { stage: "running", mode: "user", detail: "scheduled task installed" },
        { stage: "boardReady", host_id: "host-win-1", boot_id: "boot-1", host_version: "4.0.0-alpha.2", projects_count: 1 },
        {
          stage: "harnessesReady",
          harnesses: [
            { id: "codex", displayName: "Codex", installed: true, supportsMcp: true, canGenerateImages: true, canGenerateVideos: false, readiness: "needs-login", detail: "run codex login" },
            { id: "pi", displayName: "Pi", installed: true, supportsMcp: true, canGenerateImages: false, canGenerateVideos: false, readiness: "unknown" },
          ],
        },
      ];
      for (const s of steps) onProgress(s);
      return {
        profile: zeewin2,
        report: {
          probe: {
            os: "windows",
            arch: "x86_64",
            target: "windows-x64",
            shell: "cmdExe",
            remoteHome: "C:\\Users\\gab",
            installedReleases: ["4.0.0-alpha.2"],
            currentRelease: "4.0.0-alpha.2",
          },
          installedVersion: "4.0.0-alpha.2",
          hostId: "host-win-1",
          bootId: "boot-1",
          hostVersion: "4.0.0-alpha.2",
          projectsCount: 1,
          harnesses: [
            { id: "codex", displayName: "Codex", installed: true, supportsMcp: true, canGenerateImages: true, canGenerateVideos: false, readiness: "needs-login", detail: "run codex login" },
            { id: "pi", displayName: "Pi", installed: true, supportsMcp: true, canGenerateImages: false, canGenerateVideos: false, readiness: "unknown" },
          ],
        },
      };
    },
    registerExisting: async () => zeewin2,
    remove: async (machineId) => {
      state = {
        ...state,
        activeMachineId: state.activeMachineId === machineId ? "local" : state.activeMachineId,
        connectionGen: state.connectionGen + 1,
        machines: state.machines.filter((m) => m.id !== machineId),
      };
      return state;
    },
    updateHost: async (machineId, activateNow) => ({
      machineId,
      stagedDir: activateNow ? null : "/remote/releases/4.0.0-alpha.2",
      activatedVersion: activateNow ? "4.0.0-alpha.2" : null,
      bootId: activateNow ? "boot-2" : null,
    }),
    changeRunMode: async (_id, runMode) => ({ ...zeewin2, runMode }),
    localHostStatus: async () => ({ running: true, pid: 1234, version: "4.0.0-alpha.2" }),
    localHostStop: async () => true,
    ...overrides,
  };
}

describe("Remote Machines Phase 4 UI (RM-14)", () => {
  it("derives honest status badges for connecting, degraded, unreachable, staged update, and incompatible", () => {
    expect(deriveMachineStatus({ kind: "connecting" }, "4.0.0", false)).toEqual({ tone: "waiting", label: "Connecting…" });
    expect(
      deriveMachineStatus({ kind: "noHost", why: "protocol mismatch", reason: "terminal", terminalCode: "protocolIncompatible" }, "4.0.0", false),
    ).toEqual({ tone: "bad", label: "Incompatible" });
    expect(
      deriveMachineStatus(
        { kind: "connected", hostVersion: "4.0.0", since: 1, health: { status: "degraded", missedPongs: 1, lastSeenMs: Date.now() } },
        "4.0.0",
        false,
      ),
    ).toEqual({ tone: "warn", label: "Degraded" });
    expect(
      deriveMachineStatus(
        { kind: "connected", hostVersion: "4.0.0", since: 1, health: { status: "unreachable", missedPongs: 3, lastSeenMs: Date.now() - 10_000 } },
        "4.0.0",
        false,
      ).label,
    ).toContain("Unreachable");
    expect(
      deriveMachineStatus({ kind: "connected", hostVersion: "3.9.0", since: 1 }, "4.0.0", true),
    ).toEqual({ tone: "warn", label: "Update staged" });
    expect(
      deriveMachineStatus({ kind: "connected", hostVersion: "3.9.0", since: 1 }, "4.0.0", false, false),
    ).toEqual({ tone: "warn", label: "Update available" });
    expect(
      deriveMachineStatus({ kind: "connected", hostVersion: "3.9.0", since: 1 }, "4.0.0", false, true),
    ).toEqual({ tone: "warn", label: "Restart host" });
  });

  it("MachineSwitcher lists Local and saved remote machines and emits selection", async () => {
    const selected: string[] = [];
    const at = document.createElement("div");
    document.body.append(at);
    root = createRoot(at);
    await act(async () => {
      root?.render(
        <MachineSwitcher
          activeMachineId="local"
          machines={[zeewin2]}
          linkState={{ kind: "connected", hostVersion: "4.0.0-alpha.2", since: 1, host: { hostId: "h-loc", bootId: "b-1", os: "macos", arch: "aarch64", hostname: "mac", homeDir: "/Users/g", pathSep: "/", capabilities: [] } }}
          appVersion="4.0.0-alpha.2"
          onSelect={(id) => selected.push(id)}
          onAddMachine={() => undefined}
          onOpenSettings={() => undefined}
        />,
      );
    });
    const trigger = at.querySelector<HTMLButtonElement>(".machine-trigger");
    expect(trigger?.textContent).toContain("Local");
    expect(trigger?.textContent).toContain("macOS");
    await act(async () => trigger?.click());
    const winOpt = [...at.querySelectorAll<HTMLButtonElement>(".machine-option")].find((b) =>
      b.textContent?.includes("Windows Box"),
    );
    expect(winOpt).toBeTruthy();
    await act(async () => winOpt?.click());
    expect(selected).toEqual(["zeewin2"]);
  });

  it("AddMachineDialog surfaces host-key prompt on unknown fingerprint and completes 4-stage install", async () => {
    let probeCalls = 0;
    const added: Array<{ id: string; switchNow: boolean }> = [];
    const api = stubMachines({
      probe: async (_target, reply) => {
        probeCalls += 1;
        if (!reply) {
          throw new Error("ssh-host-key-unknown: Host key verification failed for zeewin2");
        }
        return {
          os: "windows",
          arch: "x86_64",
          target: "windows-x64",
          shell: "cmdExe",
          remoteHome: "C:\\Users\\gab",
          installedReleases: [],
          currentRelease: null,
        };
      },
    });
    const at = document.createElement("div");
    document.body.append(at);
    root = createRoot(at);
    await act(async () => {
      root?.render(
        <AddMachineDialog
          machines={api}
          onAdded={(profile, switchNow) => added.push({ id: profile.id, switchNow })}
          onClose={() => undefined}
        />,
      );
    });

    const targetInput = at.querySelector<HTMLInputElement>('input[name="sshTarget"]');
    expect(targetInput).toBeTruthy();
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
      setter?.call(targetInput, "gab@zeewin2");
      targetInput?.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const testBtn = [...at.querySelectorAll("button")].find((b) => b.textContent === "Test connection");
    await act(async () => testBtn?.click());
    // Unknown host key surfaces the verification reply input (never disabling StrictHostKeyChecking).
    const replyInput = at.querySelector<HTMLInputElement>('input[name="askpassReply"]');
    expect(replyInput).toBeTruthy();
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
      setter?.call(replyInput, "yes");
      replyInput?.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => testBtn?.click());
    expect(probeCalls).toBe(2);
    expect(at.textContent).toContain("Windows (x86_64)");

    const installBtn = [...at.querySelectorAll("button")].find((b) => b.textContent === "Install & connect");
    await act(async () => installBtn?.click());
    expect(at.textContent).toContain("1. Installed");
    expect(at.textContent).toContain("Needs sign-in");
    // Installed, sign-in not known: said plainly and neutrally; warning only for what needs the person.
    const tones = [...at.querySelectorAll(".machine-harness-state")].map((one) => [one.textContent, one.getAttribute("data-tone")]);
    expect(tones).toEqual([
      ["Needs sign-in", "warn"],
      ["Installed", "neutral"],
    ]);
    const switchBtn = [...at.querySelectorAll("button")].find((b) => b.textContent?.includes("Switch to Windows Box"));
    await act(async () => switchBtn?.click());
    expect(added).toEqual([{ id: "zeewin2", switchNow: true }]);
  });

  it("MachineSettingsDialog triggers staged update, opens private login terminal, and confirms machine removal", async () => {
    const updateSpy = vi.fn(async (id: string, activateNow: boolean) => ({
      machineId: id,
      stagedDir: activateNow ? null : "/staged",
      activatedVersion: activateNow ? "4.0.0-alpha.2" : null,
      bootId: null,
    }));
    const removeSpy = vi.fn(async () => ({
      activeMachineId: "local",
      connectionGen: 3,
      appVersion: "4.0.0-alpha.2",
      minProtocol: 15,
      maxProtocol: 15,
      machines: [],
    }));
    const api = stubMachines({ updateHost: updateSpy, remove: removeSpy });
    const requests: HostRequest[] = [];
    const bridge = {
      onEvent: () => () => undefined,
      request: async (req: HostRequest): Promise<HostResponse> => {
        requests.push(req);
        if (req.op === "board" && req.call.call === "harnesses") {
          return {
            kind: "board",
            reply: {
              reply: "harnesses",
              harnesses: [
                { id: "codex", displayName: "Codex", installed: true, supportsMcp: true, canGenerateImages: true, canGenerateVideos: false, readiness: "needs-login", detail: "run codex login" },
                { id: "pi", displayName: "Pi", installed: true, supportsMcp: true, canGenerateImages: false, canGenerateVideos: false, readiness: "unknown" },
              ],
            },
          };
        }
        if (req.op === "loginPaneSpawn") {
          return { kind: "paneSpawned", pane_id: "login-9" };
        }
        if (req.op === "paneAttach") {
          return {
            kind: "paneAttached",
            pane: { paneId: "login-9", alive: true, exitCode: null, cols: 100, rows: 28, seq: 0, rootStatus: null, subStatuses: [] },
            replay_base64: "",
            replay_end_seq: 0,
            truncated: false,
            attach: 1,
            replay_chunked: false,
          };
        }
        return { kind: "ok" };
      },
    };
    const at = document.createElement("div");
    document.body.append(at);
    root = createRoot(at);
    await act(async () => {
      root?.render(
        <MachineSettingsDialog
          bridge={bridge}
          machines={api}
          activeMachineId="zeewin2"
          profile={zeewin2}
          linkState={{
            kind: "connected",
            hostVersion: "4.0.0-alpha.1",
            since: 1,
            host: { hostId: "host-win-1", bootId: "b1", os: "windows", arch: "x86_64", hostname: "ZEEWIN2", homeDir: "C:\\Users\\gab", pathSep: "\\", capabilities: ["update-readiness", "member-mcp"] },
          }}
          appVersion="4.0.0-alpha.2"
          hasActiveAgents={true}
          onUpdated={() => undefined}
          onRemove={async (machineId) => void (await api.remove(machineId))}
          onClose={() => undefined}
        />,
      );
    });
    const tones = [...at.querySelectorAll(".machine-harness-state")].map((one) => [one.textContent, one.getAttribute("data-tone")]);
    expect(tones).toEqual([
      ["Needs sign-in", "warn"],
      ["Installed", "neutral"],
    ]);
    const stageBtn = [...at.querySelectorAll("button")].find((b) => b.textContent === "Stage update in background");
    await act(async () => stageBtn?.click());
    expect(updateSpy).toHaveBeenCalledWith("zeewin2", false);

    const loginBtn = [...at.querySelectorAll("button")].find((b) => b.textContent === "Log in");
    await act(async () => loginBtn?.click());
    expect(requests.some((r) => r.op === "loginPaneSpawn" && r.harness === "codex")).toBe(true);

    const removeStart = [...at.querySelectorAll("button")].find((b) => b.textContent === "Remove machine…");
    await act(async () => removeStart?.click());
    const confirmBtn = [...at.querySelectorAll("button")].find((b) => b.textContent?.includes("Agents are running"));
    expect(confirmBtn).toBeTruthy();
    await act(async () => confirmBtn?.click());
    expect(removeSpy).toHaveBeenCalledWith("zeewin2");
  });

  it("MachineSettingsDialog has the window remove the machine, waits for it, and closes only once it is removed", async () => {
    const order: string[] = [];
    let answer = { done: () => undefined as void, refuse: (_why: Error) => undefined as void };
    const bridge = { onEvent: () => () => undefined, request: async (): Promise<HostResponse> => ({ kind: "ok" }) };
    const at = document.createElement("div");
    document.body.append(at);
    root = createRoot(at);
    await act(async () => {
      root?.render(
        <MachineSettingsDialog
          bridge={bridge}
          machines={stubMachines({
            remove: async () => {
              throw new Error("the window removes the machine it is on, not the dialog");
            },
          })}
          activeMachineId="zeewin2"
          profile={zeewin2}
          linkState={{ kind: "connected", hostVersion: "4.0.0-alpha.2", since: 1 }}
          appVersion="4.0.0-alpha.2"
          hasActiveAgents={false}
          onUpdated={() => undefined}
          onRemove={(machineId) => {
            order.push(`remove ${machineId}`);
            return new Promise<void>((done, refuse) => {
              answer = { done, refuse };
            });
          }}
          onClose={() => order.push("close")}
        />,
      );
    });
    const button = (words: string) => [...at.querySelectorAll("button")].find((b) => b.textContent === words);
    await act(async () => button("Remove machine…")?.click());
    await act(async () => button("Yes, remove machine")?.click());
    // Waited for, as long as the window takes over it: it can be neither pressed twice nor taken back.
    expect(order).toEqual(["remove zeewin2"]);
    expect(button("Removing…")?.disabled).toBe(true);
    expect(button("Keep it")?.disabled).toBe(true);

    // Not removed: the dialog stays, with why, and it can be asked again.
    await act(async () => answer.refuse(new Error("could not save machines.json: read-only file system")));
    expect(order).toEqual(["remove zeewin2"]);
    expect(at.querySelector('[role="alert"]')?.textContent).toBe("could not save machines.json: read-only file system");
    expect(button("Yes, remove machine")?.disabled).toBe(false);

    await act(async () => button("Yes, remove machine")?.click());
    await act(async () => answer.done());
    expect(order).toEqual(["remove zeewin2", "remove zeewin2", "close"]);
  });

  it("MachineSettingsDialog offers Restart local host when the local host runs another version, pausing reconnects around it", async () => {
    const order: string[] = [];
    const restartSpy = vi.fn(async (resume?: boolean) => {
      order.push(`restart:${String(resume)}`);
      return { stopped: true, pausedProjects: ["alpha", "beta"], note: null };
    });
    const api = stubMachines({
      localHostStatus: async () => ({ running: true, pid: 42, version: "4.0.0-alpha.1" }),
      localHostRestart: restartSpy,
    });
    const updated = vi.fn((note: string, stagedOnly?: boolean) => {
      order.push(`updated:${String(stagedOnly)}`);
      return note;
    });
    const bridge = { onEvent: () => () => undefined, request: async (): Promise<HostResponse> => ({ kind: "ok" }) };
    const at = document.createElement("div");
    document.body.append(at);
    root = createRoot(at);
    await act(async () => {
      root?.render(
        <MachineSettingsDialog
          bridge={bridge}
          machines={api}
          activeMachineId="local"
          profile={null}
          linkState={{ kind: "connected", hostVersion: "4.0.0-alpha.1", since: 1 }}
          appVersion="4.0.0-alpha.2"
          hasActiveAgents={true}
          onUpdated={updated}
          onRemove={async () => undefined}
          onClose={() => undefined}
          onPauseReconnect={() => order.push("pause")}
          onResumeReconnect={() => order.push("resume")}
        />,
      );
    });
    expect(at.textContent).toContain("Update available: local host runs 4.0.0-alpha.1; this window ships 4.0.0-alpha.2.");
    // The boot service is a remote machine's only: the local host (a Microsoft Store install
    // above all, `UPD-25`) is never offered it.
    expect(at.textContent).not.toContain("Unattended boot service");
    expect(at.textContent).not.toContain("Background service");
    const restartBtn = [...at.querySelectorAll("button")].find((b) => b.textContent === "Restart local host");
    expect(restartBtn?.disabled).toBe(false);
    await act(async () => restartBtn?.click());
    expect(restartSpy).toHaveBeenCalledWith(true);
    expect(order).toEqual(["pause", "restart:true", "updated:false", "resume"]);
    expect(updated.mock.calls[0]?.[0]).toContain("2 paused projects resume in their saved conversations: alpha, beta.");
  });

  it("MachineSettingsDialog always resumes reconnecting when Restart local host fails, and offers it for an incompatible host", async () => {
    const order: string[] = [];
    const api = stubMachines({
      localHostStatus: async () => ({ running: true, pid: null, version: null }),
      localHostRestart: async () => {
        order.push("restart");
        throw new Error("Could not pause the project alpha (busy); the local host was left running.");
      },
    });
    const bridge = { onEvent: () => () => undefined, request: async (): Promise<HostResponse> => ({ kind: "ok" }) };
    const at = document.createElement("div");
    document.body.append(at);
    root = createRoot(at);
    await act(async () => {
      root?.render(
        <MachineSettingsDialog
          bridge={bridge}
          machines={api}
          activeMachineId="local"
          profile={null}
          linkState={{ kind: "noHost", why: "speaks protocol 99", reason: "terminal", terminalCode: "protocolIncompatible" }}
          appVersion="4.0.0-alpha.2"
          hasActiveAgents={false}
          onUpdated={() => order.push("updated")}
          onRemove={async () => undefined}
          onClose={() => undefined}
          onPauseReconnect={() => order.push("pause")}
          onResumeReconnect={() => order.push("resume")}
        />,
      );
    });
    expect(at.textContent).toContain("it is Incompatible");
    const restartBtn = [...at.querySelectorAll("button")].find((b) => b.textContent === "Restart local host");
    await act(async () => restartBtn?.click());
    expect(order).toEqual(["pause", "restart", "resume"]);
    expect(at.querySelector('[role="alert"]')?.textContent).toContain("the local host was left running");
    expect(restartBtn?.disabled).toBe(false);
  });

  it("App resets projects and reconnects cleanly when switching from Local to a remote machine", async () => {
    let activeTarget = "local";
    let since = 1;
    const stateListeners = new Set<() => void>();
    const emitState = () => {
      for (const l of stateListeners) l();
    };
    let linkState: LinkState = {
      kind: "connected",
      hostVersion: "4.0.0-alpha.2",
      since,
      host: { hostId: "host-local", bootId: "b-loc", os: "macos", arch: "aarch64", hostname: "mac", homeDir: "/Users/g", pathSep: "/", capabilities: ["update-readiness", "member-mcp"] },
    };
    const link: Link = {
      state: () => linkState,
      onState: (listener) => {
        stateListeners.add(listener);
        return () => stateListeners.delete(listener);
      },
      onEvent: (_listener: (ev: HostEvent) => void) => () => undefined,
      retryNow: () => {
        since += 1;
        linkState = {
          kind: "connected",
          hostVersion: "4.0.0-alpha.2",
          since,
          host:
            activeTarget === "local"
              ? { hostId: "host-local", bootId: "b-loc", os: "macos", arch: "aarch64", hostname: "mac", homeDir: "/Users/g", pathSep: "/", capabilities: ["update-readiness", "member-mcp"] }
              : { hostId: "host-win-1", bootId: "b-win", os: "windows", arch: "x86_64", hostname: "ZEEWIN2", homeDir: "C:\\Users\\gab", pathSep: "\\", capabilities: ["update-readiness", "member-mcp"] },
        };
        emitState();
      },
      request: async (req) => {
        if (req.op === "board" && req.call.call === "projectList") {
          return {
            kind: "board",
            reply: {
              reply: "projects",
              projects:
                activeTarget === "local"
                  ? [{ slug: "local-app", name: "Local App", dir: "/Users/g/local-app", description: "", paused: false }]
                  : [{ slug: "win-app", name: "Remote Win App", dir: "C:\\work\\win-app", description: "", paused: false }],
            },
          };
        }
        if (req.op === "board" && req.call.call === "show") {
          const slug = req.project ?? "local-app";
          return {
            kind: "board",
            reply: {
              reply: "board",
              board: {
                project: {
                  slug,
                  name: slug === "win-app" ? "Remote Win App" : "Local App",
                  dir: slug === "win-app" ? "C:\\work\\win-app" : "/Users/g/local-app",
                  description: "",
                  paused: false,
                },
                change: 1,
                members: [],
                tasks: [],
                unreadForYou: 0,
                defaultTeamDiffering: [],
              },
            },
          };
        }
        return { kind: "ok" };
      },
    };
    const api = stubMachines({
      select: async (machineId) => {
        activeTarget = machineId;
        return {
          activeMachineId: machineId,
          connectionGen: machineId === "local" ? 1 : 2,
          appVersion: "4.0.0-alpha.2",
          minProtocol: 15,
          maxProtocol: 15,
          machines: [zeewin2],
        };
      },
    });
    const at = document.createElement("div");
    document.body.append(at);
    root = createRoot(at);
    await act(async () => {
      root?.render(<App link={link} machines={api} />);
    });
    expect(at.textContent).toContain("Local App");
    expect(at.textContent).not.toContain("Remote Win App");

    // Switch to remote Windows Box via MachineSwitcher.
    const trigger = at.querySelector<HTMLButtonElement>(".machine-trigger");
    await act(async () => trigger?.click());
    const winOpt = [...at.querySelectorAll<HTMLButtonElement>(".machine-option")].find((b) =>
      b.textContent?.includes("Windows Box"),
    );
    await act(async () => winOpt?.click());
    expect(at.textContent).toContain("Remote Win App");
    expect(at.textContent).not.toContain("Local App");
  });
});
