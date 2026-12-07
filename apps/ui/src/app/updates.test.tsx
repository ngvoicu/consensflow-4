// @vitest-environment jsdom
// The window's own updater UI (`UPD-19`, tested by `UPD-20`): every phase of the Updates dialog
// and the banner, channel switching and a broken preference, per-version dismissal (with and
// without session storage), the `.shell-banners` stack, the host handoff and its blockers, every
// install kind, the quiet polling timers, the local "Restart local host" control, the macOS
// Local Network notice and the resume toast.

import { act, type ReactNode, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import type { HostResponse } from "../bindings/HostResponse";
import type { Link, LinkState } from "../host/link";
import type { LocalHostRestartOutcome, MachinesApi, MachinesState } from "../host/machines";
import {
  dismissVersion,
  FIRST_QUIET_CHECK_MS,
  formatBytes,
  formatPubDate,
  type InstallKind,
  isVersionDismissed,
  type LocalHostReadinessView,
  type LocalNetworkNotice,
  nextQuietDelay,
  QUIET_CHECK_INTERVAL_MS,
  type ResumeNoticeView,
  type UpdatePhase,
  type UpdateSnapshot,
  type UpdatesApi,
  updateBadge,
} from "../host/updates";
import { App } from "./App";
import { MachineSettingsDialog } from "./dialogs/MachineSettingsDialog";
import { UpdatesDialog, versionFromPageUrl } from "./dialogs/UpdatesDialog";
import { osFamily, showsUpdateBanner, showsUpdatesBanners, UpdatesBanner } from "./UpdatesBanner";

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

// ---------------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------------

let root: Root | null = null;
let consoleErrors: unknown[][] = [];

beforeEach(() => {
  consoleErrors = [];
  vi.spyOn(console, "error").mockImplementation((...args: unknown[]) => {
    consoleErrors.push(args);
  });
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  vi.useRealTimers();
  vi.restoreAllMocks();
  try {
    window.sessionStorage.clear();
  } catch {
    // A test made storage throw; restoring the mocks above undid it.
  }
  // React warnings (act, keys, DOM nesting) fail the test that caused them.
  expect(consoleErrors).toEqual([]);
});

async function mount(node: ReactNode): Promise<HTMLElement> {
  const el = document.createElement("div");
  document.body.append(el);
  root = createRoot(el);
  await act(async () => root?.render(node));
  return el;
}

async function rerender(node: ReactNode): Promise<void> {
  await act(async () => root?.render(node));
}

async function click(target: HTMLElement | null | undefined): Promise<void> {
  expect(target).toBeTruthy();
  await act(async () => target?.click());
}

/** The buttons in `within` whose text is `text` exactly (trimmed). */
function buttons(within: ParentNode, text: string): HTMLButtonElement[] {
  return [...within.querySelectorAll<HTMLButtonElement>("button")].filter((b) => b.textContent?.trim() === text);
}

function button(within: ParentNode, text: string): HTMLButtonElement {
  const found = buttons(within, text);
  expect(found, `button "${text}"`).toHaveLength(1);
  return found[0] as HTMLButtonElement;
}

const SHA = "3f9a2c7d1e5b8a0f4c6d2e9b7a1c3e5f7092d4b6a8c0e2f4a6b8c0d2e4f6a8b0";
const PAGE = "https://github.com/ngvoicu/consensflow-4/releases/tag/v4.0.0-alpha.7";
const MAC: InstallKind = { kind: "macAppWritable", bundlePath: "/Applications/ConsensFlow 4.app" };
const NOTICE: LocalNetworkNotice = {
  version: "4.0.0-alpha.6",
  title: "Allow ConsensFlow 4 on your local network",
  body: "macOS asks once whether ConsensFlow 4 may reach machines on your network.",
  settingsUrl: "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork",
  manualPath: "Privacy & Security › Local Network",
};

function available(over: Partial<Extract<UpdatePhase, { kind: "available" }>> = {}): UpdatePhase {
  return {
    kind: "available",
    version: "4.0.0-alpha.7",
    pubDate: "2026-12-01T10:00:00Z",
    notes: "Fixes the board.",
    pageUrl: PAGE,
    targetSize: 52_428_800,
    inApp: true,
    manualReason: null,
    osTooOld: null,
    hostCompatibility: { kind: "compatible", negotiated: 16 },
    ...over,
  };
}

function ready(over: Partial<Extract<UpdatePhase, { kind: "ready" }>> = {}): UpdatePhase {
  return {
    kind: "ready",
    version: "4.0.0-alpha.7",
    pubDate: "2026-12-01T10:00:00Z",
    notes: "Fixes the board.",
    pageUrl: PAGE,
    filePath: "/tmp/cf4-update/ConsensFlow4.app.tar.gz",
    fileSize: 52_428_800,
    sha256: SHA,
    hostCompatibility: { kind: "compatible", negotiated: 16 },
    installError: null,
    ...over,
  };
}

function snap(over: Partial<UpdateSnapshot> = {}): UpdateSnapshot {
  return {
    installKind: MAC,
    currentVersion: "4.0.0-alpha.6",
    channel: "alpha",
    preferenceProblem: null,
    pollingEnabled: true,
    autoPoll: true,
    inAppSupported: true,
    localNetworkNotice: null,
    lastCheckedMs: Date.UTC(2026, 11, 6, 9, 30),
    backoffUntilMs: null,
    swapped: false,
    phase: { kind: "idle", upToDateVersion: "4.0.0-alpha.6" },
    ...over,
  };
}

function readinessView(over: Partial<LocalHostReadinessView> = {}): LocalHostReadinessView {
  return {
    running: true,
    hostVersion: "4.0.0-alpha.6",
    minProtocol: 16,
    maxProtocol: 16,
    wantedVersion: "4.0.0-alpha.7",
    plan: null,
    readiness: { supported: true, error: null, activeTurns: 0, blockers: [], openProjects: [] },
    ...over,
  };
}

type StubUpdates = UpdatesApi & {
  [K in keyof UpdatesApi]: UpdatesApi[K] & ReturnType<typeof vi.fn>;
} & {
  emitChanged(next: UpdateSnapshot): void;
  emitOpenDialog(): void;
  emitResumeNotice(notice: ResumeNoticeView): void;
};

/** An updater whose every call is a spy answering `first` (or what `over` says). */
function stubUpdates(first: UpdateSnapshot, over: Partial<UpdatesApi> = {}): StubUpdates {
  const changed = new Set<(s: UpdateSnapshot) => void>();
  const opened = new Set<() => void>();
  const resumed = new Set<(n: ResumeNoticeView) => void>();
  // What the shell holds now: commands answer with it, as the real shell does.
  let current = first;
  const keep = (next: UpdateSnapshot) => {
    current = next;
    return next;
  };
  const api = {
    snapshot: vi.fn(async () => current),
    check: vi.fn(async () => current),
    setChannel: vi.fn(async (channel: UpdateSnapshot["channel"]) => keep({ ...current, channel, preferenceProblem: null })),
    keepChannel: vi.fn(async () => keep({ ...current, preferenceProblem: null })),
    download: vi.fn(async () => current),
    install: vi.fn(async () => current),
    pauseAndInstall: vi.fn(async () => current),
    readiness: vi.fn(async () => readinessView()),
    takeResumeNotice: vi.fn(async () => null),
    openPage: vi.fn(async () => undefined),
    openLocalNetworkSettings: vi.fn(async () => undefined),
    dismissLocalNetworkNotice: vi.fn(async () => keep({ ...current, localNetworkNotice: null })),
    onChanged: vi.fn((listener: (s: UpdateSnapshot) => void) => {
      changed.add(listener);
      return () => changed.delete(listener);
    }),
    onOpenDialog: vi.fn((listener: () => void) => {
      opened.add(listener);
      return () => opened.delete(listener);
    }),
    onResumeNotice: vi.fn((listener: (n: ResumeNoticeView) => void) => {
      resumed.add(listener);
      return () => resumed.delete(listener);
    }),
  } as unknown as StubUpdates;
  for (const [name, impl] of Object.entries(over)) {
    (api as unknown as Record<string, unknown>)[name] = vi.fn(impl as (...args: never[]) => unknown);
  }
  api.emitChanged = (next) => changed.forEach((l) => l(next));
  api.emitOpenDialog = () => opened.forEach((l) => l());
  api.emitResumeNotice = (notice) => resumed.forEach((l) => l(notice));
  return api;
}

const LOCAL_HOST = {
  hostId: "host-local",
  bootId: "b-loc",
  os: "macos",
  arch: "aarch64",
  hostname: "mac",
  homeDir: "/Users/test",
  pathSep: "/",
  capabilities: ["fs-browse"],
};

type StubLink = Link & {
  pauseReconnect: Mock<() => void>;
  resumeReconnect: Mock<() => void>;
  retryNow: Mock<() => void>;
};

function stubLink(state: LinkState = { kind: "connected", hostVersion: "4.0.0-alpha.6", since: 1, host: LOCAL_HOST }): StubLink {
  return {
    state: () => state,
    onState: () => () => undefined,
    onEvent: () => () => undefined,
    retryNow: vi.fn<() => void>(),
    pauseReconnect: vi.fn<() => void>(),
    resumeReconnect: vi.fn<() => void>(),
    request: async (req): Promise<HostResponse> => {
      if (req.op === "board" && req.call.call === "projectList") {
        return { kind: "board", reply: { reply: "projects", projects: [] } };
      }
      return { kind: "ok" };
    },
  };
}

function stubMachines(over: Partial<MachinesApi> = {}): MachinesApi {
  const state: MachinesState = {
    activeMachineId: "local",
    connectionGen: 1,
    appVersion: "4.0.0-alpha.6",
    minProtocol: 16,
    maxProtocol: 16,
    machines: [],
  };
  return {
    list: async () => state,
    select: async () => state,
    probe: async () => {
      throw new Error("not used");
    },
    install: async () => {
      throw new Error("not used");
    },
    registerExisting: async () => {
      throw new Error("not used");
    },
    remove: async () => state,
    updateHost: async () => {
      throw new Error("not used");
    },
    changeRunMode: async () => {
      throw new Error("not used");
    },
    localHostStatus: async () => ({ running: true, pid: 4242, version: "4.0.0-alpha.6" }),
    localHostStop: async () => true,
    ...over,
  };
}

/** The dialog as App drives it: the snapshot a command answers with is shown next. */
function DialogHarness({ updates, initial, link }: { updates: UpdatesApi; initial: UpdateSnapshot; link?: StubLink }) {
  const [snapshot, setSnapshot] = useState<UpdateSnapshot | null>(initial);
  return <UpdatesDialog updates={updates} snapshot={snapshot} link={link} onSnapshot={setSnapshot} onClose={() => undefined} />;
}

async function mountDialog(initial: UpdateSnapshot, updates: StubUpdates = stubUpdates(initial), link?: StubLink) {
  const el = await mount(<DialogHarness updates={updates} initial={initial} {...(link ? { link } : {})} />);
  return { el, updates };
}

function phaseOf(el: ParentNode): string | null {
  return el.querySelector<HTMLElement>(".updates-phase")?.dataset.phase ?? null;
}

function channelButtons(el: ParentNode): HTMLButtonElement[] {
  return [...el.querySelectorAll<HTMLButtonElement>(".updates-segmented button")];
}

/** The order spies were first called in. */
function order(...spies: Array<ReturnType<typeof vi.fn>>): number[] {
  return spies.map((spy) => spy.mock.invocationCallOrder[0] ?? Number.NaN);
}

// ---------------------------------------------------------------------------------------------
// Helpers in `host/updates.ts`
// ---------------------------------------------------------------------------------------------

describe("update helpers", () => {
  it("formats bytes, dates, release page versions and the OS family", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(-5)).toBe("0 B");
    expect(formatBytes(Number.NaN)).toBe("0 B");
    expect(formatBytes(1023)).toBe("1023 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(52_428_800)).toBe("50.0 MB");
    expect(formatBytes(150 * 1024 * 1024)).toBe("150 MB");
    expect(formatBytes(3 * 1024 ** 3)).toBe("3.0 GB");
    expect(formatPubDate("not a date")).toBe("not a date");
    expect(formatPubDate("2026-12-01T10:00:00Z")).toMatch(/2026/);

    expect(versionFromPageUrl(PAGE)).toBe("4.0.0-alpha.7");
    expect(versionFromPageUrl("https://example.test/releases/tag/v4.0.1/?from=app#notes")).toBe("4.0.1");
    expect(versionFromPageUrl(null)).toBeUndefined();
    expect(versionFromPageUrl("")).toBeUndefined();

    expect(osFamily(MAC)).toBe("macOS");
    expect(osFamily({ kind: "winNsisInstalled", installDir: "C:\\CF4" })).toBe("Windows");
    expect(osFamily({ kind: "devOrCandidate", reason: "dev" })).toBe("this system");
  });

  it("badges the command bar by the most pressing state", () => {
    expect(updateBadge(null)).toBeNull();
    expect(updateBadge(snap())).toBeNull();
    expect(updateBadge(snap({ phase: available() }))).toBe("available");
    expect(updateBadge(snap({ phase: { kind: "downloading", version: "4.0.0-alpha.7", pubDate: "", notes: "", pageUrl: PAGE, receivedBytes: 1, totalBytes: 2, hostCompatibility: { kind: "unknown" } } }))).toBe("available");
    expect(updateBadge(snap({ phase: ready() }))).toBe("ready");
    expect(updateBadge(snap({ swapped: true }))).toBe("ready");
    expect(updateBadge(snap({ preferenceProblem: "bad JSON", phase: available() }))).toBe("error");
    expect(updateBadge(snap({ localNetworkNotice: NOTICE }))).toBe("notice");
  });

  it("waits 10 s first, then about 6 h with jitter, longer when the feed backs off, never past a timer's limit", () => {
    expect(FIRST_QUIET_CHECK_MS).toBe(10_000);
    expect(nextQuietDelay(0, null, () => 0)).toBe(Math.round(QUIET_CHECK_INTERVAL_MS * 0.9));
    expect(nextQuietDelay(0, null, () => 0.5)).toBe(QUIET_CHECK_INTERVAL_MS);
    expect(nextQuietDelay(0, null, () => 1)).toBe(Math.round(QUIET_CHECK_INTERVAL_MS * 1.1));
    expect(nextQuietDelay(1000, 1000 + 8 * 3600_000, () => 0.5)).toBe(8 * 3600_000);
    expect(nextQuietDelay(1000, 1000 + 60_000, () => 0.5)).toBe(QUIET_CHECK_INTERVAL_MS);
    expect(nextQuietDelay(0, 90 * 24 * 3600_000, () => 0.5)).toBe(2_147_483_647);
  });
});

// ---------------------------------------------------------------------------------------------
// 1. Every phase of the dialog and the banner
// ---------------------------------------------------------------------------------------------

describe("Updates dialog phases", () => {
  it("idle: up to date with the last check, and Check for updates forces a check", async () => {
    const { el, updates } = await mountDialog(snap());
    expect(phaseOf(el)).toBe("idle");
    expect(el.textContent).toContain("You're up to date");
    expect(el.textContent).toContain("4.0.0-alpha.6 is the latest Alpha release.");
    expect(el.textContent).toContain("Last checked");
    expect(el.querySelector(".updates-version")?.textContent).toBe("v4.0.0-alpha.6");
    expect(el.querySelector(".updates-kind")?.textContent).toBe("macOS app");

    await click(button(el, "Check for updates"));
    expect(updates.check).toHaveBeenCalledTimes(1);
    expect(updates.check).toHaveBeenCalledWith(true);
    expect(showsUpdateBanner(snap(), null)).toBe(false);
  });

  it("idle without a check yet says so", async () => {
    const { el } = await mountDialog(snap({ lastCheckedMs: null, phase: { kind: "idle", upToDateVersion: null } }));
    expect(el.textContent).toContain("Not checked yet in this window.");
  });

  it("checking: says so and disables the channel and the check", async () => {
    const { el } = await mountDialog(snap({ phase: { kind: "checking" } }));
    expect(phaseOf(el)).toBe("checking");
    expect(el.textContent).toContain("Checking for updates…");
    expect(channelButtons(el).every((b) => b.disabled)).toBe(true);
    expect(buttons(el, "Check for updates")).toHaveLength(0);
    expect(showsUpdateBanner(snap({ phase: { kind: "checking" } }), null)).toBe(false);
  });

  it("available: version, date, size and notes as plain text; download and the page", async () => {
    const notes = 'Fixes <b>bold</b>.\n<script>window.pwned = true</script><img src="x" onerror="window.pwned = true">';
    const { el, updates } = await mountDialog(snap({ phase: available({ notes }) }));
    expect(phaseOf(el)).toBe("available");
    expect(el.textContent).toContain("ConsensFlow 4 4.0.0-alpha.7 is available");
    const facts = el.querySelector(".updates-facts");
    expect(facts?.textContent).toContain("4.0.0-alpha.7");
    expect(facts?.textContent).toContain(formatPubDate("2026-12-01T10:00:00Z"));
    expect(facts?.textContent).toContain("50.0 MB");

    const pre = el.querySelector<HTMLPreElement>("pre.updates-notes");
    expect(pre?.textContent).toBe(notes);
    expect(pre?.querySelector("script, img, b")).toBeNull();
    expect(el.querySelector(".updates-dialog script, .updates-dialog img")).toBeNull();
    expect((window as { pwned?: boolean }).pwned).toBeUndefined();

    await click(button(el, "Download update"));
    expect(updates.download).toHaveBeenCalledTimes(1);
    await click(button(el, "Open download page"));
    expect(updates.openPage).toHaveBeenCalledWith("4.0.0-alpha.7");
  });

  it("available but the OS is too old: required and current OS, the page and no download", async () => {
    const phase = available({ inApp: false, osTooOld: { requiredOs: "14.0", currentOs: "13.6.1" } });
    const { el, updates } = await mountDialog(snap({ phase }));
    expect(el.querySelector(".updates-caution")?.textContent).toBe("Requires macOS 14.0 (running 13.6.1).");
    expect(buttons(el, "Download update")).toHaveLength(0);
    await click(button(el, "Open download page"));
    expect(updates.openPage).toHaveBeenCalledWith("4.0.0-alpha.7");

    const banner = await mount(
      <UpdatesBanner updates={updates} snapshot={snap({ phase })} dismissed={null} onDismiss={() => undefined} onOpenDialog={() => undefined} />,
    );
    expect(banner.textContent).toContain("Requires macOS 14.0.");
    expect(buttons(banner, "Download update")).toHaveLength(0);
    expect(buttons(banner, "Open download page")).toHaveLength(1);
  });

  it("downloading: a progress bar with bytes and percent", async () => {
    const phase: UpdatePhase = {
      kind: "downloading",
      version: "4.0.0-alpha.7",
      pubDate: "",
      notes: "",
      pageUrl: PAGE,
      receivedBytes: 1_572_864,
      totalBytes: 3_145_728,
      hostCompatibility: { kind: "compatible", negotiated: 16 },
    };
    const { el, updates } = await mountDialog(snap({ phase }));
    expect(phaseOf(el)).toBe("downloading");
    const progress = el.querySelector("progress");
    expect(progress?.getAttribute("value")).toBe("1572864");
    expect(progress?.getAttribute("max")).toBe("3145728");
    expect(el.querySelector(".updates-bytes")?.textContent).toBe("1.5 MB / 3.0 MB (50%)");
    expect(buttons(el, "Check for updates")).toHaveLength(0);

    const banner = await mount(
      <UpdatesBanner updates={updates} snapshot={snap({ phase })} dismissed={null} onDismiss={() => undefined} onOpenDialog={() => undefined} />,
    );
    expect(banner.querySelector(".update-banner")?.getAttribute("data-tone")).toBe("progress");
    expect(banner.textContent).toContain("Downloading 4.0.0-alpha.7…");
    expect(banner.textContent).toContain("50%");
  });

  it("downloading without a known size shows the bytes so far", async () => {
    const phase: UpdatePhase = {
      kind: "downloading",
      version: "4.0.0-alpha.7",
      pubDate: "",
      notes: "",
      pageUrl: PAGE,
      receivedBytes: 2048,
      totalBytes: 0,
      hostCompatibility: { kind: "unknown" },
    };
    const { el } = await mountDialog(snap({ phase }));
    expect(el.querySelector(".updates-bytes")?.textContent).toBe("2.0 KB");
  });

  it("ready with a compatible host: SHA-256, live terminals kept, Install and restart installs in place", async () => {
    const { el, updates } = await mountDialog(snap({ phase: ready() }));
    expect(phaseOf(el)).toBe("ready");
    expect(updates.readiness).toHaveBeenCalled();
    const code = el.querySelector(".updates-verified code");
    expect(code?.textContent).toBe(`${SHA.slice(0, 12)}…`);
    expect(code?.getAttribute("title")).toBe(SHA);
    expect(el.textContent).toContain("The local cf-host and its live agent terminals stay running across the restart.");

    await click(button(el, "Install and restart"));
    expect(updates.install).toHaveBeenCalledWith(false);
    expect(updates.pauseAndInstall).not.toHaveBeenCalled();
  });

  it("ready after a failed install: an alert, and the verified file can be tried again", async () => {
    const { el, updates } = await mountDialog(snap({ phase: ready({ installError: "The disk is full.  " }) }));
    const alert = [...el.querySelectorAll('[role="alert"]')].map((a) => a.textContent).join(" ");
    expect(alert).toContain("The install did not finish (The disk is full). The verified file is still ready: you can try again.");
    expect(phaseOf(el)).toBe("ready");
    const install = button(el, "Install and restart");
    expect(install.disabled).toBe(false);
    await click(install);
    expect(updates.install).toHaveBeenCalledWith(false);

    const banner = await mount(
      <UpdatesBanner
        updates={updates}
        snapshot={snap({ phase: ready({ installError: "The disk is full." }) })}
        dismissed={null}
        onDismiss={() => undefined}
        onOpenDialog={() => undefined}
      />,
    );
    expect(banner.textContent).toContain("The last install did not finish; the verified file is kept to try again.");
    await click(button(banner, "Install and restart"));
    expect(updates.install).toHaveBeenLastCalledWith(false);
  });

  it("installing: the shell's words, everything held", async () => {
    const phase: UpdatePhase = { kind: "installing", version: "4.0.0-alpha.7", message: "Replacing the app bundle…" };
    const { el, updates } = await mountDialog(snap({ phase }));
    expect(phaseOf(el)).toBe("installing");
    expect(el.querySelector(".updates-headline")?.textContent).toBe("Replacing the app bundle…");
    expect(channelButtons(el).every((b) => b.disabled)).toBe(true);
    expect(buttons(el, "Check for updates")).toHaveLength(0);
    expect(buttons(el, "Install and restart")).toHaveLength(0);

    const banner = await mount(
      <UpdatesBanner updates={updates} snapshot={snap({ phase })} dismissed={null} onDismiss={() => undefined} onOpenDialog={() => undefined} />,
    );
    expect(banner.textContent).toContain("Replacing the app bundle…");
    expect(banner.querySelector("button")).toBeNull();
  });

  it("swapped: dialog and banner say to restart, nothing can be retried", async () => {
    const phase: UpdatePhase = { kind: "swapped", version: "4.0.0-alpha.7", message: "Quit and reopen ConsensFlow 4 to finish." };
    const swapped = snap({ phase, swapped: true });
    const { el, updates } = await mountDialog(swapped);
    expect(phaseOf(el)).toBe("swapped");
    expect(el.textContent).toContain("Update 4.0.0-alpha.7 installed");
    expect(el.textContent).toContain("Quit and reopen ConsensFlow 4 to finish.");
    expect(channelButtons(el).every((b) => b.disabled)).toBe(true);
    expect(buttons(el, "Check for updates")).toHaveLength(0);
    expect(buttons(el, "Install and restart")).toHaveLength(0);
    expect(buttons(el, "Download update")).toHaveLength(0);

    const banner = await mount(
      <UpdatesBanner updates={updates} snapshot={swapped} dismissed={null} onDismiss={() => undefined} onOpenDialog={() => undefined} />,
    );
    expect(banner.textContent).toContain("Update 4.0.0-alpha.7 installed — restart ConsensFlow 4.");
    expect(banner.querySelector(".update-banner")?.getAttribute("data-tone")).toBe("ready");
  });

  it("error: an alert, Check again forces a check, the page opens at the version its address names", async () => {
    const pageUrl = "https://github.com/ngvoicu/consensflow-4/releases/tag/v4.0.1";
    const { el, updates } = await mountDialog(snap({ phase: { kind: "error", message: "The feed answered 503.", pageUrl } }));
    expect(phaseOf(el)).toBe("error");
    expect(el.querySelector('.updates-phase [role="alert"]')?.textContent).toBe("The feed answered 503.");
    await click(button(el, "Check again"));
    expect(updates.check).toHaveBeenCalledWith(true);
    await click(button(el, "Open download page"));
    expect(updates.openPage).toHaveBeenCalledWith("4.0.1");
    expect(showsUpdateBanner(snap({ phase: { kind: "error", message: "x", pageUrl } }), null)).toBe(false);
  });

  it("error without a page has no page button; a failing command is shown as an alert", async () => {
    const updates = stubUpdates(snap(), { check: async () => Promise.reject("offline") });
    const { el } = await mountDialog(snap({ phase: { kind: "error", message: "No network.", pageUrl: null } }), updates);
    expect(buttons(el, "Open download page")).toHaveLength(0);
    await click(button(el, "Check again"));
    expect(el.querySelector('.dialog-refusal[role="alert"]:not(.updates-phase *)')?.textContent).toBe("offline");
  });

  it("before the first snapshot it says it is reading", async () => {
    const updates = stubUpdates(snap());
    const el = await mount(<UpdatesDialog updates={updates} snapshot={null} onSnapshot={() => undefined} onClose={() => undefined} />);
    expect(el.textContent).toContain("Reading the update status…");
  });
});

// ---------------------------------------------------------------------------------------------
// 2–3. Channel and a broken preference
// ---------------------------------------------------------------------------------------------

describe("channel", () => {
  it("switching Alpha → Stable sets the channel, then checks; the active clean channel does nothing", async () => {
    const { el, updates } = await mountDialog(snap({ channel: "alpha" }));
    const [alpha, stable] = channelButtons(el);
    expect(alpha?.getAttribute("aria-pressed")).toBe("true");
    expect(stable?.getAttribute("aria-pressed")).toBe("false");

    await click(alpha);
    expect(updates.setChannel).not.toHaveBeenCalled();
    expect(updates.check).not.toHaveBeenCalled();

    await click(stable);
    expect(updates.setChannel).toHaveBeenCalledWith("stable");
    expect(updates.check).toHaveBeenCalledWith(true);
    const [set, checked] = order(updates.setChannel, updates.check);
    expect(set).toBeLessThan(checked as number);
    // The answer was shown: Stable is now the pressed one.
    expect(channelButtons(el)[1]?.getAttribute("aria-pressed")).toBe("true");
    expect(el.textContent).toContain("Only releases marked stable.");

    await click(channelButtons(el)[0]);
    expect(updates.setChannel).toHaveBeenLastCalledWith("alpha");
    expect(updates.check).toHaveBeenCalledTimes(2);
  });

  it("a refused channel change does not check", async () => {
    const updates = stubUpdates(snap(), { setChannel: async () => Promise.reject(new Error("cannot write updates.json")) });
    const { el } = await mountDialog(snap(), updates);
    await click(channelButtons(el)[1]);
    expect(updates.check).not.toHaveBeenCalled();
    expect(el.querySelector('p.dialog-refusal[role="alert"]')?.textContent).toBe("cannot write updates.json");
  });

  it("a preference that could not be read: an alert and Keep <channel>", async () => {
    const problem = "updates.json is not valid JSON (line 1).";
    const { el, updates } = await mountDialog(snap({ channel: "stable", preferenceProblem: problem }));
    const warning = el.querySelector('.updates-warning[role="alert"]');
    expect(warning?.textContent).toContain("Update settings could not be read.");
    expect(warning?.textContent).toContain(problem);
    await click(button(el, "Keep Stable"));
    expect(updates.keepChannel).toHaveBeenCalledTimes(1);
    expect(el.querySelector(".updates-warning")).toBeNull();
  });

  it("a broken preference names Alpha too, and choosing the shown channel still writes it", async () => {
    const { el, updates } = await mountDialog(snap({ channel: "alpha", preferenceProblem: "unreadable" }));
    expect(buttons(el, "Keep Alpha")).toHaveLength(1);
    await click(channelButtons(el)[0]);
    expect(updates.setChannel).toHaveBeenCalledWith("alpha");
    expect(updates.check).toHaveBeenCalledWith(true);
  });
});

// ---------------------------------------------------------------------------------------------
// App wiring: banners, dismissal, stacking, polling, toast, entry points
// ---------------------------------------------------------------------------------------------

async function mountApp(updates: UpdatesApi | undefined, link: StubLink = stubLink(), machines?: MachinesApi) {
  return mount(<App link={link} {...(updates ? { updates } : {})} {...(machines ? { machines } : {})} />);
}

function updateLine(el: ParentNode): HTMLElement | null {
  return el.querySelector<HTMLElement>('.update-banner:not([data-tone="notice"])');
}

describe("per-version dismissal", () => {
  it("hides the dismissed version only; a newer one, ready and swapped still show", async () => {
    const updates = stubUpdates(snap({ phase: available() }));
    const el = await mountApp(updates);
    expect(updateLine(el)?.textContent).toContain("ConsensFlow 4 4.0.0-alpha.7 is available.");

    await click(el.querySelector<HTMLButtonElement>('[aria-label="Dismiss update notification"]'));
    expect(updateLine(el)).toBeNull();
    expect(el.querySelector(".shell-banners")).toBeNull();
    expect(window.sessionStorage.getItem("cf4.updates.dismissedVersion")).toBe("4.0.0-alpha.7");
    expect(isVersionDismissed("4.0.0-alpha.7")).toBe(true);

    // The same offer again stays hidden.
    await act(async () => updates.emitChanged(snap({ phase: available() })));
    expect(updateLine(el)).toBeNull();

    // Ready and installed are not offers: they show for the dismissed version.
    await act(async () => updates.emitChanged(snap({ phase: ready() })));
    expect(updateLine(el)?.textContent).toContain("Update 4.0.0-alpha.7 is ready to install.");
    await act(async () =>
      updates.emitChanged(snap({ swapped: true, phase: { kind: "swapped", version: "4.0.0-alpha.7", message: "" } })),
    );
    expect(updateLine(el)?.textContent).toContain("Update 4.0.0-alpha.7 installed");

    // A newer offer shows again.
    await act(async () => updates.emitChanged(snap({ phase: available({ version: "4.0.0-alpha.8" }) })));
    expect(updateLine(el)?.textContent).toContain("ConsensFlow 4 4.0.0-alpha.8 is available.");
  });

  it("keeps working in memory when session storage throws", async () => {
    const denied = () => {
      throw new DOMException("The operation is insecure.", "SecurityError");
    };
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(denied);
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(denied);
    expect(isVersionDismissed("4.0.0-alpha.7")).toBe(false);
    expect(() => dismissVersion("4.0.0-alpha.7")).not.toThrow();

    const updates = stubUpdates(snap({ phase: available() }));
    const el = await mountApp(updates);
    expect(updateLine(el)).not.toBeNull();
    await click(el.querySelector<HTMLButtonElement>('[aria-label="Dismiss update notification"]'));
    expect(updateLine(el)).toBeNull();
    expect(showsUpdateBanner(snap({ phase: available() }), "4.0.0-alpha.7")).toBe(false);

    await act(async () => updates.emitChanged(snap({ phase: available({ version: "4.0.0-alpha.8" }) })));
    expect(updateLine(el)?.textContent).toContain("4.0.0-alpha.8");
  });

  it("the helpers agree with the banner rules", () => {
    expect(showsUpdatesBanners(null, null)).toBe(false);
    expect(showsUpdatesBanners(snap(), null)).toBe(false);
    expect(showsUpdatesBanners(snap({ localNetworkNotice: NOTICE }), null)).toBe(true);
    expect(showsUpdateBanner(snap({ phase: available() }), null)).toBe(true);
    expect(showsUpdateBanner(snap({ phase: available() }), "4.0.0-alpha.7")).toBe(false);
    expect(showsUpdateBanner(snap({ phase: ready() }), "4.0.0-alpha.7")).toBe(true);
    // Never for builds that do not update themselves.
    expect(showsUpdateBanner(snap({ installKind: { kind: "winMsixStore", packageFullName: null }, phase: available() }), null)).toBe(false);
    expect(showsUpdateBanner(snap({ installKind: { kind: "devOrCandidate", reason: "dev" }, phase: ready() }), null)).toBe(false);
  });
});

describe(".shell-banners", () => {
  it("stacks the host line, the update line and the Local Network notice in one container", async () => {
    const link = stubLink({ kind: "noHost", why: "Nothing answers on the socket.", reason: "stopped" });
    const updates = stubUpdates(snap({ phase: available(), localNetworkNotice: NOTICE }));
    const el = await mountApp(updates, link);
    const stacks = el.querySelectorAll(".shell-banners");
    expect(stacks).toHaveLength(1);
    const children = [...(stacks[0] as HTMLElement).children];
    expect(children).toHaveLength(3);
    expect(children[0]?.matches("p.host-down")).toBe(true);
    expect(children[0]?.textContent).toContain("The host is not running.");
    expect(children[1]?.matches('.update-banner[data-tone="offer"]')).toBe(true);
    expect(children[1]?.textContent).toContain("4.0.0-alpha.7 is available");
    expect(children[2]?.matches('.update-banner[data-tone="notice"]')).toBe(true);
    expect(children[2]?.textContent).toContain(NOTICE.title);
  });

  it("is absent when nothing is to be said", async () => {
    const el = await mountApp(stubUpdates(snap()));
    expect(el.querySelector(".shell-banners")).toBeNull();
    const plain = await mountApp(undefined);
    expect(plain.querySelector(".shell-banners")).toBeNull();
    expect(buttons(plain, "Updates")).toHaveLength(0);
  });
});

// ---------------------------------------------------------------------------------------------
// 6. Host handoff
// ---------------------------------------------------------------------------------------------

describe("host handoff", () => {
  const incompatible = snap({
    phase: ready({ hostCompatibility: { kind: "requiresHostRestart", runningMin: 15, runningMax: 15, updateMin: 16, updateMax: 16 } }),
  });
  const blocked = readinessView({
    readiness: {
      supported: true,
      error: null,
      activeTurns: 2,
      blockers: [
        { projectSlug: "alpha", projectName: "Alpha App", member: "worker-1", task: "T-4", reason: "turn in progress" },
        { projectSlug: "alpha", projectName: "Alpha App", member: "chief", task: null, reason: "command running" },
      ],
      openProjects: ["Alpha App", "Beta"],
    },
  });

  it("lists the blockers and offers only Pause projects, update & restart", async () => {
    const updates = stubUpdates(incompatible, { readiness: async () => blocked });
    const { el } = await mountDialog(incompatible, updates, stubLink());
    expect(el.textContent).toContain("The local host speaks protocol 15–15; this update needs 16–16, so the host restarts with it.");
    expect(el.textContent).toContain("Open now: Alpha App, Beta.");
    expect(el.textContent).toContain("2 agent terminals are at work and would be cut by a restart now:");
    const items = [...el.querySelectorAll(".updates-blockers li")];
    expect(items).toHaveLength(2);
    expect(items[0]?.querySelector(".updates-blocker-project")?.textContent).toBe("Alpha App");
    expect(items[0]?.querySelector(".updates-blocker-member")?.textContent).toBe("@worker-1");
    expect(items[0]?.querySelector(".updates-blocker-task")?.textContent).toBe("T-4");
    expect(items[0]?.querySelector(".updates-blocker-reason")?.textContent).toBe("turn in progress");
    expect(items[1]?.querySelector(".updates-blocker-task")).toBeNull();
    expect(buttons(el, "Install and restart")).toHaveLength(0);
    expect(button(el, "Pause projects, update & restart").className).toBe("primary-button");

    // The banner sends the person to the dialog rather than installing blind.
    const opened = vi.fn();
    const banner = await mount(
      <UpdatesBanner updates={updates} snapshot={incompatible} dismissed={null} onDismiss={() => undefined} onOpenDialog={opened} />,
    );
    await click(button(banner, "Pause projects, update & restart"));
    expect(opened).toHaveBeenCalledTimes(1);
    expect(updates.pauseAndInstall).not.toHaveBeenCalled();
  });

  it("pauses reconnecting before the install and keeps it paused once swapped", async () => {
    const done = snap({ swapped: true, phase: { kind: "swapped", version: "4.0.0-alpha.7", message: "Relaunching…" } });
    const updates = stubUpdates(incompatible, { readiness: async () => blocked, pauseAndInstall: async () => done });
    const link = stubLink();
    const { el } = await mountDialog(incompatible, updates, link);
    await click(button(el, "Pause projects, update & restart"));
    expect(link.pauseReconnect).toHaveBeenCalledTimes(1);
    expect(updates.pauseAndInstall).toHaveBeenCalledTimes(1);
    const [paused, installed] = order(link.pauseReconnect, updates.pauseAndInstall);
    expect(paused).toBeLessThan(installed as number);
    expect(link.resumeReconnect).not.toHaveBeenCalled();
    expect(phaseOf(el)).toBe("swapped");
  });

  it("resumes reconnecting and shows the error when the install is refused", async () => {
    const updates = stubUpdates(incompatible, {
      readiness: async () => blocked,
      pauseAndInstall: async () => Promise.reject(new Error("The host would not stop.")),
    });
    const link = stubLink();
    const { el } = await mountDialog(incompatible, updates, link);
    await click(button(el, "Pause projects, update & restart"));
    expect(link.pauseReconnect).toHaveBeenCalledTimes(1);
    expect(link.resumeReconnect).toHaveBeenCalledTimes(1);
    expect(order(link.pauseReconnect, link.resumeReconnect)[0]).toBeLessThan(order(link.resumeReconnect)[0] as number);
    expect(el.querySelector('p.dialog-refusal[role="alert"]')?.textContent).toBe("The host would not stop.");
    expect(button(el, "Pause projects, update & restart").disabled).toBe(false);
  });

  it("resumes reconnecting when nothing was swapped in, and shows why", async () => {
    const notSwapped = snap({
      phase: ready({
        hostCompatibility: { kind: "requiresHostRestart", runningMin: 15, runningMax: 15, updateMin: 16, updateMax: 16 },
        installError: "The installer exited with code 2.",
      }),
    });
    const updates = stubUpdates(incompatible, { readiness: async () => blocked, pauseAndInstall: async () => notSwapped });
    const link = stubLink();
    const { el } = await mountDialog(incompatible, updates, link);
    await click(button(el, "Pause projects, update & restart"));
    expect(link.resumeReconnect).toHaveBeenCalledTimes(1);
    expect(el.querySelector('.updates-phase [role="alert"]')?.textContent).toContain("The installer exited with code 2");
  });

  it("a compatible host still offers the handoff as the quiet choice", async () => {
    const updates = stubUpdates(snap({ phase: ready() }));
    const link = stubLink();
    const { el } = await mountDialog(snap({ phase: ready() }), updates, link);
    const quiet = button(el, "Pause projects, update & restart");
    expect(quiet.className).toBe("quiet-button");
    await click(quiet);
    expect(link.pauseReconnect).toHaveBeenCalledTimes(1);
    expect(updates.pauseAndInstall).toHaveBeenCalledTimes(1);
  });

  it("an unknown compatibility with a running host asks for the handoff", async () => {
    const unknown = snap({ phase: ready({ hostCompatibility: { kind: "unknown" } }) });
    const { el } = await mountDialog(unknown, stubUpdates(unknown, { readiness: async () => readinessView({ running: true }) }));
    expect(buttons(el, "Install and restart")).toHaveLength(0);
    expect(button(el, "Pause projects, update & restart").className).toBe("primary-button");
  });
});

// ---------------------------------------------------------------------------------------------
// 7. Install kinds
// ---------------------------------------------------------------------------------------------

describe("install kinds", () => {
  it("a read-only or translocated Mac app: Move to Applications and the page, no download", async () => {
    const kind: InstallKind = { kind: "macAppReadOnlyOrTranslocated", bundlePath: null, reason: "App Translocation" };
    const s = snap({ installKind: kind, inAppSupported: false, phase: available({ inApp: false }) });
    const { el, updates } = await mountDialog(s);
    expect(el.querySelector(".updates-kind")?.textContent).toBe("Move to Applications");
    expect(el.textContent).toContain("This copy cannot replace itself (App Translocation). Move ConsensFlow 4 to the Applications folder");
    expect(el.textContent).toContain("Move to Applications to install updates here");
    expect(buttons(el, "Download update")).toHaveLength(0);
    const pages = buttons(el, "Open download page");
    expect(pages).toHaveLength(2);
    await click(pages[0]);
    expect(updates.openPage).toHaveBeenCalledWith("4.0.0-alpha.7");

    const banner = await mount(
      <UpdatesBanner updates={updates} snapshot={s} dismissed={null} onDismiss={() => undefined} onOpenDialog={() => undefined} />,
    );
    expect(banner.textContent).toContain("Move ConsensFlow 4 to Applications to update it here.");
    expect(buttons(banner, "Download update")).toHaveLength(0);
    expect(buttons(banner, "Open download page")).toHaveLength(1);
  });

  it.each<InstallKind>([
    { kind: "winPortableExe", extractDir: "C:\\Temp\\cf4", launcherExe: "C:\\Tools\\cf4.exe" },
    { kind: "winPortableZip", appDir: "D:\\cf4" },
  ])("a portable Windows copy ($kind): Portable and the page, no download", async (kind) => {
    const s = snap({
      installKind: kind,
      inAppSupported: false,
      phase: available({ inApp: false, manualReason: "Portable copies are replaced by hand." }),
    });
    const { el, updates } = await mountDialog(s);
    expect(el.querySelector(".updates-kind")?.textContent).toBe("Portable");
    expect(el.textContent).toContain("A portable copy does not install updates itself");
    expect(el.textContent).toContain("Portable copies are replaced by hand.");
    expect(buttons(el, "Download update")).toHaveLength(0);
    expect(buttons(el, "Open download page").length).toBeGreaterThan(0);
    // Idle, the install note's page button opens the running version's page.
    await rerender(<DialogHarness key="idle" updates={updates} initial={snap({ installKind: kind, inAppSupported: false })} />);
    await click(button(el, "Open download page"));
    expect(updates.openPage).toHaveBeenLastCalledWith("4.0.0-alpha.6");
  });

  it("the Microsoft Store: managed elsewhere, no channel, no check, never polled", async () => {
    vi.useFakeTimers();
    const s = snap({
      installKind: { kind: "winMsixStore", packageFullName: "ConsensFlow4_4.0.0.0_x64__abc" },
      pollingEnabled: false,
      autoPoll: false,
      inAppSupported: false,
      phase: available(),
    });
    const updates = stubUpdates(s);
    const el = await mountApp(updates);
    expect(el.querySelector(".shell-banners")).toBeNull();
    await click(button(el, "Updates"));
    expect(el.querySelector(".updates-kind")?.textContent).toBe("Managed by Microsoft Store");
    expect(el.textContent).toContain("Updates come through the Microsoft Store; this window does not check for them.");
    expect(el.querySelector(".updates-channel")).toBeNull();
    expect(el.querySelector(".updates-status")).toBeNull();
    expect(buttons(el, "Check for updates")).toHaveLength(0);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(FIRST_QUIET_CHECK_MS + 1_000);
    });
    expect(updates.check).not.toHaveBeenCalled();
  });

  it("a development or candidate build: disabled, no check, never polled", async () => {
    vi.useFakeTimers();
    const s = snap({
      installKind: { kind: "devOrCandidate", reason: "Built with `cargo tauri dev`." },
      pollingEnabled: false,
      autoPoll: false,
      inAppSupported: false,
    });
    const updates = stubUpdates(s);
    const el = await mountApp(updates);
    await click(button(el, "Updates"));
    expect(el.querySelector(".updates-kind")?.textContent).toBe("Disabled in development/candidate build");
    expect(el.textContent).toContain("Built with `cargo tauri dev`.");
    expect(el.textContent).toContain("This build does not check for updates.");
    expect(buttons(el, "Check for updates")).toHaveLength(0);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(FIRST_QUIET_CHECK_MS + 1_000);
    });
    expect(updates.check).not.toHaveBeenCalled();
  });
});

// ---------------------------------------------------------------------------------------------
// 8. Quiet polling
// ---------------------------------------------------------------------------------------------

describe("quiet polling", () => {
  const SIX_H = QUIET_CHECK_INTERVAL_MS;

  it("checks quietly 10 s after the window starts, not before, then about every 6 h", async () => {
    vi.useFakeTimers();
    const updates = stubUpdates(snap({ pollingEnabled: true, autoPoll: true }));
    await mountApp(updates);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(FIRST_QUIET_CHECK_MS - 1);
    });
    expect(updates.check).not.toHaveBeenCalled();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
    });
    expect(updates.check).toHaveBeenCalledTimes(1);
    expect(updates.check).toHaveBeenCalledWith(false);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(Math.floor(SIX_H * 0.9) - 1);
    });
    expect(updates.check).toHaveBeenCalledTimes(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(Math.ceil(SIX_H * 0.2) + 1);
    });
    expect(updates.check).toHaveBeenCalledTimes(2);
    expect(updates.check).toHaveBeenLastCalledWith(false);
  });

  it("a shell from before UPD-19 (no autoPoll) still polls", async () => {
    vi.useFakeTimers();
    const s = snap();
    delete s.autoPoll;
    const updates = stubUpdates(s);
    await mountApp(updates);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(FIRST_QUIET_CHECK_MS);
    });
    expect(updates.check).toHaveBeenCalledWith(false);
  });

  it("a test build (autoPoll: false) never checks by itself", async () => {
    vi.useFakeTimers();
    const updates = stubUpdates(snap({ pollingEnabled: true, autoPoll: false }));
    await mountApp(updates);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(FIRST_QUIET_CHECK_MS + 1_000);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(SIX_H * 1.2);
    });
    expect(updates.check).not.toHaveBeenCalled();
  });

  it("stops once the app was swapped", async () => {
    vi.useFakeTimers();
    const updates = stubUpdates(
      snap({ swapped: true, phase: { kind: "swapped", version: "4.0.0-alpha.7", message: "Restart to finish." } }),
    );
    const el = await mountApp(updates);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(SIX_H * 1.2);
    });
    expect(updates.check).not.toHaveBeenCalled();
    expect(updateLine(el)?.textContent).toContain("installed — restart ConsensFlow 4.");
  });

  it("stops when a snapshot turns polling off mid-way", async () => {
    vi.useFakeTimers();
    const updates = stubUpdates(snap());
    await mountApp(updates);
    await act(async () => updates.emitChanged(snap({ pollingEnabled: false })));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(SIX_H * 1.2);
    });
    expect(updates.check).not.toHaveBeenCalled();
  });
});

// ---------------------------------------------------------------------------------------------
// 9. Restart local host
// ---------------------------------------------------------------------------------------------

type Spies = {
  onPauseReconnect: Mock<() => void>;
  onResumeReconnect: Mock<() => void>;
  onUpdated: Mock<(note: string, stagedOnly?: boolean) => void>;
};

function makeSpies(): Spies {
  return { onPauseReconnect: vi.fn<() => void>(), onResumeReconnect: vi.fn<() => void>(), onUpdated: vi.fn<(note: string, stagedOnly?: boolean) => void>() };
}

describe("Restart local host", () => {
  function renderSettings(
    machines: MachinesApi,
    linkState: LinkState,
    spies: Spies,
  ) {
    return mount(
      <MachineSettingsDialog
        bridge={stubLink(linkState)}
        machines={machines}
        activeMachineId="local"
        profile={null}
        linkState={linkState}
        appVersion="4.0.0-alpha.7"
        hasActiveAgents={false}
        onUpdated={spies.onUpdated}
        onRemoved={() => undefined}
        onClose={() => undefined}
        onPauseReconnect={spies.onPauseReconnect}
        onResumeReconnect={spies.onResumeReconnect}
      />,
    );
  }

  const skewed: LinkState = { kind: "connected", hostVersion: "4.0.0-alpha.6", since: 1, host: LOCAL_HOST };

  it("shows the version skew and restarts: pause, restart, resume, report", async () => {
    const restart = vi.fn(async (): Promise<LocalHostRestartOutcome> => ({ stopped: true, pausedProjects: ["alpha", "beta"] }));
    const spies = makeSpies();
    const el = await renderSettings(stubMachines({ localHostRestart: restart }), skewed, spies);
    expect(el.textContent).toContain("Update available: local host runs 4.0.0-alpha.6; this window ships 4.0.0-alpha.7.");
    const restartButton = button(el, "Restart local host");
    expect(restartButton.className).toBe("primary-button");
    await click(restartButton);
    expect(restart).toHaveBeenCalledWith(true);
    const [paused, restarted, resumed, updated] = order(spies.onPauseReconnect, restart, spies.onResumeReconnect, spies.onUpdated);
    expect(paused).toBeLessThan(restarted as number);
    expect(restarted).toBeLessThan(resumed as number);
    expect(updated).toBeLessThan(resumed as number);
    expect(spies.onUpdated).toHaveBeenCalledWith(
      "Local host restarting with this window's version (4.0.0-alpha.7); 2 paused projects resume in their saved conversations: alpha, beta.",
      false,
    );
  });

  it("names an incompatible protocol", async () => {
    const spies = makeSpies();
    const el = await renderSettings(
      stubMachines({
        localHostStatus: async () => ({ running: true, pid: 7, version: "4.0.0-alpha.3" }),
        localHostRestart: async () => ({ stopped: true, pausedProjects: [] }),
      }),
      { kind: "noHost", why: "protocol 14 is not spoken here", reason: "terminal", terminalCode: "protocolIncompatible" },
      spies,
    );
    expect(el.textContent).toContain("Local host runs 4.0.0-alpha.3 and speaks another protocol than this window (4.0.0-alpha.7): it is Incompatible.");
    await click(button(el, "Restart local host"));
    expect(spies.onResumeReconnect).toHaveBeenCalledTimes(1);
    expect(spies.onUpdated).toHaveBeenCalledWith("Local host restarting with this window's version (4.0.0-alpha.7).", false);
  });

  it("always resumes reconnecting when the restart throws", async () => {
    const spies = makeSpies();
    const el = await renderSettings(
      stubMachines({ localHostRestart: async () => Promise.reject(new Error("launchctl refused")) }),
      skewed,
      spies,
    );
    await click(button(el, "Restart local host"));
    expect(spies.onPauseReconnect).toHaveBeenCalledTimes(1);
    expect(spies.onResumeReconnect).toHaveBeenCalledTimes(1);
    expect(spies.onUpdated).not.toHaveBeenCalled();
    expect(el.textContent).toContain("launchctl refused");
    expect(button(el, "Restart local host").disabled).toBe(false);
  });

  it("from the App, pauses and resumes the window's own link and reconnects", async () => {
    const restart = vi.fn(async (): Promise<LocalHostRestartOutcome> => ({ stopped: true, pausedProjects: [] }));
    const link = stubLink(skewed);
    const machines = stubMachines({ localHostRestart: restart, list: async () => ({ activeMachineId: "local", connectionGen: 1, appVersion: "4.0.0-alpha.7", minProtocol: 16, maxProtocol: 16, machines: [] }) });
    const el = await mountApp(undefined, link, machines);
    await click(el.querySelector<HTMLButtonElement>(".machine-trigger"));
    await click([...el.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find((b) => b.textContent?.includes("Machine settings")));
    await click(button(el, "Restart local host"));
    expect(link.pauseReconnect).toHaveBeenCalledTimes(1);
    expect(link.resumeReconnect).toHaveBeenCalledTimes(1);
    expect(link.retryNow).toHaveBeenCalled();
    expect(order(link.pauseReconnect)[0]).toBeLessThan(order(restart)[0] as number);
    expect(order(restart)[0]).toBeLessThan(order(link.resumeReconnect)[0] as number);
    expect(el.querySelector(".status-text")?.textContent).toBe("Local host restarting with this window's version (4.0.0-alpha.7).");
  });
});

// ---------------------------------------------------------------------------------------------
// 10. Local Network notice, resume toast, entry points
// ---------------------------------------------------------------------------------------------

describe("Local Network notice", () => {
  it("the banner opens System Settings, shows a refusal inline, and dismisses", async () => {
    const updates = stubUpdates(snap({ localNetworkNotice: NOTICE }), {
      openLocalNetworkSettings: async () => Promise.reject("System Settings did not open."),
    });
    const el = await mountApp(updates);
    const line = el.querySelector<HTMLElement>('.update-banner[data-tone="notice"]');
    expect(line?.textContent).toContain(`${NOTICE.title}.`);
    expect(line?.textContent).toContain(NOTICE.manualPath);
    await click(button(line as HTMLElement, "Open System Settings"));
    expect(updates.openLocalNetworkSettings).toHaveBeenCalledTimes(1);
    expect(line?.querySelector('[role="alert"]')?.textContent).toBe("System Settings did not open.");
    await click(button(line as HTMLElement, "Dismiss"));
    expect(updates.dismissLocalNetworkNotice).toHaveBeenCalledTimes(1);
    expect(line?.querySelector('[role="alert"]')).toBeNull();
  });

  it("the dialog shows title, body and path, opens System Settings and dismisses", async () => {
    const s = snap({ localNetworkNotice: NOTICE });
    const updates = stubUpdates(s, { openLocalNetworkSettings: async () => Promise.reject(new Error("blocked")) });
    const { el } = await mountDialog(s, updates);
    const section = el.querySelector<HTMLElement>(".updates-notice");
    expect(section?.getAttribute("aria-label")).toBe(NOTICE.title);
    expect(section?.textContent).toContain(NOTICE.body);
    expect(section?.querySelector(".updates-path")?.textContent).toBe(NOTICE.manualPath);
    await click(button(section as HTMLElement, "Open System Settings"));
    expect(updates.openLocalNetworkSettings).toHaveBeenCalledTimes(1);
    expect(el.querySelector('p.dialog-refusal[role="alert"]')?.textContent).toBe("blocked");
    await click(button(section as HTMLElement, "Dismiss"));
    expect(updates.dismissLocalNetworkNotice).toHaveBeenCalledTimes(1);
    // The answer had no notice: the section is gone.
    expect(el.querySelector(".updates-notice")).toBeNull();
  });
});

describe("App entry points and the resume toast", () => {
  it("shows the resume notice taken at start, and one that arrives later", async () => {
    const updates = stubUpdates(snap(), {
      takeResumeNotice: async () => ({ resumed: ["alpha"], failed: [], warning: null, text: "Resumed alpha after the update." }),
    });
    const el = await mountApp(updates);
    expect(updates.takeResumeNotice).toHaveBeenCalledTimes(1);
    expect(el.querySelector(".status-text")?.textContent).toBe("Resumed alpha after the update.");
    await act(async () =>
      updates.emitResumeNotice({ resumed: [], failed: [{ slug: "beta", reason: "folder gone" }], warning: null, text: "Could not resume beta: folder gone." }),
    );
    expect(el.querySelector(".status-text")?.textContent).toBe("Could not resume beta: folder gone.");
  });

  it("the native menu's Check for Updates… opens the dialog", async () => {
    const updates = stubUpdates(snap());
    const el = await mountApp(updates);
    expect(el.querySelector("#updates-dialog-title")).toBeNull();
    await act(async () => updates.emitOpenDialog());
    expect(el.querySelector("#updates-dialog-title")?.textContent).toBe("Updates");
  });

  it("the command bar's Updates button carries the status dot and opens the dialog", async () => {
    const updates = stubUpdates(snap({ phase: available() }));
    const el = await mountApp(updates);
    const bar = el.querySelector<HTMLButtonElement>(".updates-button");
    expect(bar?.getAttribute("data-update-state")).toBe("available");
    expect(bar?.getAttribute("aria-label")).toBe("Updates (update available)");
    expect(bar?.querySelector(".updates-dot")?.getAttribute("data-update-state")).toBe("available");
    await click(bar);
    expect(el.querySelector('.updates-phase[data-phase="available"]')).not.toBeNull();

    // The banner's View update opens the same dialog.
    const fresh = stubUpdates(snap({ phase: ready() }));
    await act(async () => root?.unmount());
    const again = await mountApp(fresh);
    expect(again.querySelector(".updates-button")?.getAttribute("data-update-state")).toBe("ready");
    await click(button(updateLine(again) as HTMLElement, "View update"));
    expect(again.querySelector('.updates-phase[data-phase="ready"]')).not.toBeNull();
  });

  it("the machine menu's Check for updates… opens the dialog", async () => {
    const updates = stubUpdates(snap({ localNetworkNotice: NOTICE }));
    const el = await mountApp(updates, stubLink(), stubMachines());
    await click(el.querySelector<HTMLButtonElement>(".machine-trigger"));
    const item = [...el.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find((b) => b.textContent?.includes("Check for updates…"));
    expect(item?.querySelector(".updates-dot")?.getAttribute("data-update-state")).toBe("notice");
    await click(item);
    expect(el.querySelector("#updates-dialog-title")).not.toBeNull();
  });

  it("noReleaseYet: renders a friendly empty state and lets you re-check", async () => {
    const state = snap({ channel: "stable", phase: { kind: "noReleaseYet" }, lastCheckedMs: Date.UTC(2026, 11, 7, 12, 0) });
    const { el, updates } = await mountDialog(state);
    expect(phaseOf(el)).toBe("no-release-yet");
    expect(el.textContent).toContain("No stable release published yet");
    expect(el.textContent).toContain("Last checked");
    expect(showsUpdateBanner(state, null)).toBe(false);
    await click(button(el, "Check for updates"));
    expect(updates.check).toHaveBeenCalledTimes(1);
    expect(updates.check).toHaveBeenCalledWith(true);
  });

  it("unsubscribes from the shell's events when it goes", async () => {
    const offs = { changed: vi.fn(), open: vi.fn(), resume: vi.fn() };
    const updates = stubUpdates(snap(), {
      onChanged: () => offs.changed,
      onOpenDialog: () => offs.open,
      onResumeNotice: () => offs.resume,
    });
    await mountApp(updates);
    await act(async () => root?.unmount());
    root = null;
    expect(offs.changed).toHaveBeenCalledTimes(1);
    expect(offs.open).toHaveBeenCalledTimes(1);
    expect(offs.resume).toHaveBeenCalledTimes(1);
  });
});
