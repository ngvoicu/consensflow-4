// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Link, LinkState } from "../host/link";
import type { NoticeAction, NoticesApi, NoticesSnapshot, StartupNotice } from "../host/notices";
import { App } from "./App";

const { invoke, listen } = vi.hoisted(() => ({
  invoke: vi.fn(),
  listen: vi.fn<(event: string, handler: (event: { payload: NoticesSnapshot }) => void) => Promise<() => void>>(),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke, Channel: class {} }));
vi.mock("@tauri-apps/api/event", () => ({ listen }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
HTMLDialogElement.prototype.showModal ??= function () {
  this.open = true;
};

const state: LinkState = { kind: "connected", hostVersion: "4.0", since: 1 };
const link: Link = {
  state: () => state,
  onState: () => () => undefined,
  onEvent: () => () => undefined,
  request: async () => ({ kind: "board", reply: { reply: "projects", projects: [] } }),
};

const copy: NoticeAction = { kind: "copyCommand", label: "Copy command", primary: false };
const dismiss: NoticeAction = { kind: "dismiss", label: "Dismiss", primary: false };
const forever: NoticeAction = { kind: "dismissForever", label: "Don't remind", primary: false };
const ripgrep: StartupNotice = {
  id: "ripgrep-recommended",
  surface: "banner",
  cadence: "oncePerVersion",
  tone: "notice",
  title: "Install ripgrep",
  detail: "Speed up file searches.",
  commandHint: "brew install ripgrep",
  busy: false,
  statusText: null,
  error: null,
  actions: [{ kind: "installRipgrep", label: "Install", primary: true }, copy, dismiss, forever],
};
const fallback: StartupNotice = {
  ...ripgrep,
  commandHint: "sudo apt install ripgrep",
  actions: [
    { ...copy, primary: true },
    { kind: "openOfficialLink", label: "Download", primary: false },
    { kind: "recheck", label: "Recheck", primary: false },
    dismiss,
    forever,
  ],
};
const network: StartupNotice = {
  ...ripgrep,
  id: "macos-local-network",
  title: "Allow ConsensFlow 4 on your local network",
  detail: "Allow access in Privacy & Security › Local Network.",
  commandHint: null,
  actions: [{ kind: "openLocalNetworkSettings", label: "Open System Settings", primary: true }, dismiss],
};

function snapshot(revision: number, ...notices: StartupNotice[]): NoticesSnapshot {
  return { revision, notices };
}

function stubNotices(...notices: StartupNotice[]) {
  const unsubscribe = vi.fn();
  const onChanged = vi.fn<NoticesApi["onChanged"]>().mockResolvedValue(unsubscribe);
  return {
    snapshot: vi.fn<NoticesApi["snapshot"]>().mockResolvedValue(snapshot(0, ...notices)),
    runAction: vi.fn<NoticesApi["runAction"]>().mockResolvedValue(snapshot(0, ...notices)),
    dismiss: vi.fn<NoticesApi["dismiss"]>().mockResolvedValue(snapshot(1)),
    onChanged,
    unsubscribe,
    emit: (revision: number, ...items: StartupNotice[]) => act(async () => onChanged.mock.calls[0]![0](snapshot(revision, ...items))),
  };
}

let page: HTMLElement;
let root: Root;
beforeEach(() => {
  page = document.createElement("div");
  document.body.append(page);
  root = createRoot(page);
});

afterEach(() => {
  act(() => root.unmount());
  page.remove();
  Reflect.deleteProperty(navigator, "clipboard");
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.resetAllMocks();
});

async function mount(notices?: NoticesApi) {
  await act(async () => root.render(<App link={link} notices={notices} />));
}

function button(label: string, parent: ParentNode = page): HTMLButtonElement {
  const matches = [...parent.querySelectorAll("button")].filter((b) => b.textContent === label);
  expect(matches, label).toHaveLength(1);
  return matches[0]!;
}

async function click(label: string, parent?: ParentNode) {
  await act(async () => button(label, parent).click());
}

describe("startup notice snapshots", () => {
  it("uses the shell even without an updater, sending only the closed action or dismissal arguments", async () => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    const stop = vi.fn();
    listen.mockResolvedValue(stop);
    invoke.mockResolvedValueOnce(snapshot(0, fallback)).mockResolvedValueOnce(snapshot(1)).mockResolvedValueOnce(snapshot(3));
    await mount();
    expect(listen).toHaveBeenCalledExactlyOnceWith("notices://changed", expect.any(Function));
    expect(invoke).toHaveBeenCalledExactlyOnceWith("notices_snapshot");
    await click("Download");
    expect(invoke).toHaveBeenLastCalledWith("notices_run_action", { id: fallback.id, action: "openOfficialLink" });
    expect(page.querySelector(".shell-banners")).toBeNull();

    await act(async () => listen.mock.calls[0]![1]({ payload: snapshot(2, ripgrep) }));
    await click("Don't remind");
    expect(invoke).toHaveBeenLastCalledWith("notices_dismiss", { id: ripgrep.id, forever: true });
    await act(async () => root.render(null));
    expect(stop).toHaveBeenCalledOnce();
  });

  it("reads the startup probe result only after the shell listener is attached", async () => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    let attach!: (stop: () => void) => void;
    listen.mockReturnValueOnce(new Promise((resolve) => { attach = resolve; }));
    let latest = snapshot(0);
    invoke.mockImplementationOnce(async () => latest);
    await mount();
    expect(listen).toHaveBeenCalledOnce();
    expect(invoke).not.toHaveBeenCalled();

    // The probe finished and emitted before this window could hear it.
    latest = snapshot(1, ripgrep);
    await act(async () => attach(vi.fn()));
    expect(invoke).toHaveBeenCalledExactlyOnceWith("notices_snapshot");
    expect(page.querySelector(".notice-banner")?.textContent).toContain(ripgrep.title);
  });

  it("releases a listener that finishes attaching after unmount without requesting a snapshot", async () => {
    const api = stubNotices();
    let attach!: (stop: () => void) => void;
    api.onChanged.mockReturnValueOnce(new Promise((resolve) => { attach = resolve; }));
    await mount(api);
    await act(async () => root.render(null));
    await act(async () => attach(api.unsubscribe));
    expect(api.unsubscribe).toHaveBeenCalledOnce();
    expect(api.snapshot).not.toHaveBeenCalled();
  });

  it("still reads the current notices if event registration fails", async () => {
    const api = stubNotices(network);
    api.onChanged.mockRejectedValueOnce("Events unavailable");
    await mount(api);
    expect(api.snapshot).toHaveBeenCalledOnce();
    expect(page.querySelector(".notice-banner")?.textContent).toContain(network.title);
  });

  it("ignores reversed progress and completion events, including after the last notice disappears", async () => {
    const api = stubNotices(ripgrep);
    await mount(api);
    await api.emit(2, { ...fallback, error: "Installation failed." });
    await api.emit(1, { ...ripgrep, busy: true, statusText: "Installing…" });
    expect(page.querySelector('[role="alert"]')?.textContent).toBe("Installation failed.");
    expect(button("Recheck").disabled).toBe(false);
    await api.emit(4);
    await api.emit(3, ripgrep);
    expect(page.querySelector(".shell-banners")).toBeNull();
  });

  it("does not ask the desktop for notices in a plain browser", async () => {
    await mount();
    expect(invoke).not.toHaveBeenCalled();
    expect(listen).not.toHaveBeenCalled();
    expect(page.querySelector(".shell-banners")).toBeNull();
  });

  it("keeps events ahead of late snapshot and command replies, and stops listening on unmount", async () => {
    const api = stubNotices();
    let first!: (snapshot: NoticesSnapshot) => void;
    let reply!: (snapshot: NoticesSnapshot) => void;
    api.snapshot.mockReturnValue(new Promise((resolve) => { first = resolve; }));
    api.runAction.mockReturnValue(new Promise((resolve) => { reply = resolve; }));
    await mount(api);
    await api.emit(1, ripgrep);
    await act(async () => first(snapshot(0)));
    await click("Install");
    await api.emit(3);
    await act(async () => reply(snapshot(2, { ...ripgrep, busy: true })));
    expect(page.querySelector(".shell-banners")).toBeNull();
    await act(async () => root.render(null));
    expect(api.unsubscribe).toHaveBeenCalledOnce();
  });

  it("accepts a newer initial read and ignores a dismissal reply overtaken by another event", async () => {
    const api = stubNotices();
    let first!: (snapshot: NoticesSnapshot) => void;
    let reply!: (snapshot: NoticesSnapshot) => void;
    api.snapshot.mockReturnValueOnce(new Promise((resolve) => { first = resolve; }));
    api.dismiss.mockReturnValueOnce(new Promise((resolve) => { reply = resolve; }));
    await mount(api);
    await api.emit(1);
    await act(async () => first(snapshot(2, network)));
    await click("Dismiss");
    expect(api.dismiss).toHaveBeenCalledExactlyOnceWith(network.id, false);
    await api.emit(4, ripgrep);
    await act(async () => reply(snapshot(3)));
    expect(page.querySelector(".notice-banner")?.textContent).toContain(ripgrep.title);
  });

  it("recovers from a failed initial read when the startup probe publishes its result", async () => {
    const api = stubNotices();
    api.snapshot.mockRejectedValue("Not ready");
    await mount(api);
    expect(page.querySelector(".shell-banners")).toBeNull();
    await api.emit(1, network);
    expect(page.querySelector(".shell-banners")?.textContent).toContain(network.detail);
  });

  it("accepts an install result after a progress event without restoring a dismissed neighbor", async () => {
    const api = stubNotices(ripgrep, network);
    let finish!: (snapshot: NoticesSnapshot) => void;
    api.runAction.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    await mount(api);
    await click("Install");
    const installing = { ...ripgrep, busy: true, statusText: "Installing…" };
    await api.emit(1, installing, network);
    api.dismiss.mockResolvedValueOnce(snapshot(2, installing));
    await click("Dismiss", page.querySelectorAll(".notice-banner")[1]);
    await act(async () => finish(snapshot(3, { ...fallback, error: "Install failed." })));
    expect(page.querySelectorAll(".notice-banner")).toHaveLength(1);
    expect(page.querySelector('[role="alert"]')?.textContent).toBe("Install failed.");
    expect(button("Recheck").disabled).toBe(false);
  });
});

describe("startup banners", () => {
  it("disables only the active notice while starting and installing, then offers the fallback on failure", async () => {
    const api = stubNotices(ripgrep, network);
    let start!: (snapshot: NoticesSnapshot) => void;
    api.runAction.mockReturnValueOnce(new Promise((resolve) => { start = resolve; }));
    await mount(api);
    const banners = page.querySelectorAll('.shell-banners > .notice-banner[role="status"][data-tone="notice"]');
    expect(banners).toHaveLength(2);
    expect(banners[0]?.textContent).toContain(ripgrep.title);
    expect(button("Install").className).toBe("primary-button");
    expect(button("Copy command").className).toBe("quiet-button");
    await click("Install");
    await click("Install");
    expect(api.runAction).toHaveBeenCalledExactlyOnceWith(ripgrep.id, "installRipgrep");
    expect(banners[0]?.querySelector("button:enabled")).toBeNull();
    expect(button("Open System Settings").disabled).toBe(false);

    const installing = { ...ripgrep, busy: true, statusText: "Installing ripgrep…" };
    await act(async () => start(snapshot(1, installing, network)));
    expect(banners[0]?.textContent).toContain(installing.statusText);
    expect(banners[0]?.querySelector("button:enabled")).toBeNull();

    await api.emit(2, { ...fallback, error: "Installation timed out." }, network);
    expect(banners[0]?.querySelector('[role="alert"]')?.textContent).toBe("Installation timed out.");
    expect(button("Recheck").disabled).toBe(false);
    api.runAction.mockResolvedValueOnce(snapshot(3, network));
    await click("Recheck");
    expect(api.runAction).toHaveBeenLastCalledWith(ripgrep.id, "recheck");
    expect(page.querySelectorAll(".notice-banner")).toHaveLength(1);
    expect(page.querySelector(".notice-banner")?.textContent).toContain(network.title);
  });

  it("presents System Settings refusals inline and dismisses Local Network through notices", async () => {
    const api = stubNotices(network);
    api.runAction.mockRejectedValue("System Settings did not open.");
    await mount(api);
    expect(page.querySelector(".notice-banner")?.textContent).toContain(network.detail);
    await click("Open System Settings");
    expect(api.runAction).toHaveBeenCalledExactlyOnceWith(network.id, "openLocalNetworkSettings");
    expect(page.querySelector('.notice-banner [role="alert"]')?.textContent).toBe("System Settings did not open.");
    expect(page.querySelector(".notice-warning")).toBeNull();
    expect(button("Open System Settings").disabled).toBe(false);
    await click("Dismiss");
    expect(api.dismiss).toHaveBeenCalledExactlyOnceWith(network.id, false);
    expect(page.querySelector(".shell-banners")).toBeNull();
  });

  it.each(["before", "after"])("keeps a System Settings save failure when the removal event arrives %s rejection", async (order) => {
    const api = stubNotices(network);
    const warning = "Dismissed for this session only. Could not save notices.json.";
    let rejectOpen!: (message: string) => void;
    api.runAction.mockReturnValueOnce(new Promise((_, reject) => { rejectOpen = reject; }));
    await mount(api);
    await click("Open System Settings");
    expect(api.runAction).toHaveBeenCalledExactlyOnceWith(network.id, "openLocalNetworkSettings");
    if (order === "before") await api.emit(1);
    await act(async () => rejectOpen(warning));
    if (order === "after") await api.emit(1);

    expect(page.querySelector(".notice-banner")).toBeNull();
    const alert = page.querySelector('.shell-banners .notice-warning[role="alert"]');
    expect(alert?.textContent).toContain(warning);
    await click("Dismiss", alert!);
    expect(api.dismiss).not.toHaveBeenCalled();
    expect(page.querySelector(".shell-banners")).toBeNull();
  });

  it("clears a Settings refusal on successful retry without losing another notice's warning", async () => {
    const api = stubNotices(ripgrep, network);
    const warning = "Dismissed for this session only. Could not save notices.json.";
    api.dismiss.mockRejectedValueOnce(warning);
    api.runAction.mockRejectedValueOnce("System Settings did not open.").mockResolvedValueOnce(snapshot(2));
    await mount(api);
    await click("Don't remind");
    await api.emit(1, network);
    await click("Open System Settings");
    expect(page.querySelector('.notice-banner [role="alert"]')?.textContent).toBe("System Settings did not open.");
    expect(page.querySelector(".notice-warning")?.textContent).toContain(warning);
    await click("Open System Settings");
    expect(page.querySelector(".notice-banner")).toBeNull();
    expect(page.querySelectorAll(".notice-warning")).toHaveLength(1);
    expect(page.querySelector(".notice-warning")?.textContent).toContain(warning);
    await click("Dismiss");
    expect(page.querySelector(".shell-banners")).toBeNull();
  });

  it("keeps the notice on a failed dismissal and distinguishes permanent dismissal on retry", async () => {
    const api = stubNotices(ripgrep);
    api.dismiss.mockRejectedValueOnce(new Error("Cannot save preferences."));
    await mount(api);
    await click("Dismiss");
    expect(api.dismiss).toHaveBeenCalledWith(ripgrep.id, false);
    expect(page.querySelector('[role="alert"] .banner-text')?.textContent).toBe("Cannot save preferences.");
    await click("Don't remind");
    expect(api.dismiss).toHaveBeenLastCalledWith(ripgrep.id, true);
    expect(api.runAction).not.toHaveBeenCalled();
    expect(page.querySelector(".shell-banners")).toBeNull();
  });

  it.each(["Dismiss", "Don't remind"])("keeps the session-only warning after %s removes its row", async (label) => {
    const api = stubNotices(ripgrep);
    const warning = "Dismissed for this session only. Could not save notices.json.";
    let rejectDismiss!: (message: string) => void;
    api.dismiss.mockReturnValueOnce(new Promise((_, reject) => { rejectDismiss = reject; }));
    await mount(api);
    await click(label);
    await api.emit(1);
    expect(page.querySelector(".notice-banner")).toBeNull();
    await act(async () => rejectDismiss(warning));
    const alert = page.querySelector('.shell-banners [role="alert"]');
    expect(alert?.textContent).toContain(warning);
    await click("Dismiss", alert!);
    expect(api.dismiss).toHaveBeenCalledOnce();
    expect(page.querySelector(".shell-banners")).toBeNull();
  });

  it("copies the exact hint locally, offers manual copy on failure and resets feedback after two seconds", async () => {
    vi.useFakeTimers();
    const writeText = vi.fn().mockRejectedValueOnce(new Error("denied")).mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    const api = stubNotices(fallback);
    await mount(api);
    await click("Copy command");
    expect(writeText).toHaveBeenCalledExactlyOnceWith(fallback.commandHint);
    expect(page.querySelector('[role="alert"]')?.textContent).toContain("Could not copy");
    expect(page.querySelector("code")?.textContent).toBe(fallback.commandHint);
    await click("Copy command");
    expect(page.querySelector('[role="alert"]')).toBeNull();
    await act(async () => { vi.advanceTimersByTime(1999); });
    expect(button("Copied").disabled).toBe(false);
    await act(async () => { vi.advanceTimersByTime(1); });
    expect(button("Copy command").disabled).toBe(false);
    expect(api.runAction).not.toHaveBeenCalled();
    expect(api.dismiss).not.toHaveBeenCalled();
  });
});

describe("startup dialog", () => {
  it("keeps a dismissal error that arrived before the last modal row was removed", async () => {
    const api = stubNotices({ ...network, surface: "modal" });
    const warning = "Dismissed for this session only. File could not be saved.";
    api.dismiss.mockRejectedValueOnce(warning);
    await mount(api);
    await click("Dismiss");
    await api.emit(1);
    expect(page.querySelector("dialog")).toBeNull();
    expect(page.querySelector('.shell-banners [role="alert"]')?.textContent).toContain(warning);
    await click("Dismiss");
    expect(page.querySelector(".shell-banners")).toBeNull();
  });

  it("keeps all modal notices in one dialog without an empty banner stack, including during dismissal", async () => {
    const first: StartupNotice = { ...network, surface: "modal", tone: "info", cadence: "onceEver" };
    const second: StartupNotice = { ...fallback, surface: "modal" };
    const api = stubNotices(first, second);
    await mount(api);
    expect(page.querySelector(".shell-banners")).toBeNull();
    expect(page.querySelectorAll("dialog[open]")).toHaveLength(1);
    const dialog = page.querySelector("dialog")!;
    expect(dialog.querySelector("h2")?.textContent).toBe("Startup notices");
    expect(dialog.querySelectorAll("section")).toHaveLength(2);
    expect(dialog.querySelector('[data-tone="info"]')?.textContent).toContain(first.title);
    expect(dialog.textContent).toContain(second.title);
    api.dismiss.mockResolvedValueOnce(snapshot(1, second)).mockResolvedValueOnce(snapshot(2));
    await click("Dismiss", dialog.querySelector("section")!);
    expect(api.dismiss).toHaveBeenCalledExactlyOnceWith(first.id, false);
    expect(page.querySelector("dialog")).toBe(dialog);
    expect(dialog.querySelectorAll("section")).toHaveLength(1);
    await click("Don't remind", dialog);
    expect(api.dismiss).toHaveBeenLastCalledWith(second.id, true);
    expect(page.querySelector("dialog")).toBeNull();
    expect(page.querySelector(".shell-banners")).toBeNull();
  });

  it("separates the surfaces and lets Close hide the dialog without persisting a dismissal", async () => {
    const modal: StartupNotice = { ...network, surface: "modal" };
    const api = stubNotices(modal, fallback);
    await mount(api);
    expect(page.querySelector(".shell-banners")?.textContent).not.toContain(modal.title);
    expect(page.querySelector("dialog")?.textContent).not.toContain(fallback.title);
    await click("Close");
    await api.emit(1, modal, ripgrep);
    expect(page.querySelector("dialog")).toBeNull();
    expect(page.querySelector(".shell-banners")?.textContent).toContain(ripgrep.title);
    expect(api.dismiss).not.toHaveBeenCalled();
  });
});
